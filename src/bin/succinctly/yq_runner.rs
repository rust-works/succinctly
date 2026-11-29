//! yq-compatible command runner for succinctly.
//!
//! This module implements a yq-compatible CLI interface using the succinctly
//! YAML semi-indexing and jq expression evaluator.

use anyhow::{Context, Result};
use indexmap::IndexMap;
use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, IsTerminal, Read, Write};
use std::path::Path;

use succinctly::jq::document::{
    effective_keys, resolve_display_key, tail_gap_ok, DisplayKeyGuard, DocumentCursor,
    DocumentElements, DocumentFields, DocumentValue, IndentSpec, JsonConvention,
};
use succinctly::jq::escape::AsciiEscapeWriter;
use succinctly::jq::eval_generic::{
    check_nesting_depth, depth_guard_panic_message, eval_with_cursor_using, is_quoted_string_style,
    to_owned as generic_to_owned, to_owned_cursor as generic_to_owned_cursor,
    to_owned_with_comments, to_owned_with_comments_pruned, to_owned_yaml_cursor, validate_cursor,
    AnchorMark, CommentTree, GenericResult, LazyElem, NodeMeta, ObjectBuilder, SilentKind,
    KEY_STYLE_STRING, VALUE_STYLE_STRING,
};
use succinctly::jq::stream::StreamFailure;
use succinctly::jq::{
    self, alias_identity, assert_value_tree_depth, is_alias_sensitive_assign,
    nesting_depth_exceeded_message, nonfinite_display_string, nonfinite_literal_display,
    sync_aliased_paths, sync_merged_members, ArithOp, AssignOp, Builtin, DefScope, EvalError, Expr,
    FormatType, Literal, LuaOptions, MetaSlot, NumberRepr, ObjectKey, ObjectMap, OwnedValue,
    QueryResult, TomlCommentSource, XmlOptions, YqOutputEncoder, YqSemantics,
};
use succinctly::json::light::JsonCursor;
use succinctly::json::validate;
use succinctly::json::JsonIndex;
use succinctly::yaml::flow_layout::{flow_continuation, render_flow, FlowItem};
use succinctly::yaml::{
    deeper_yaml_indent, format_float_yq_yaml, format_float_yq_yaml_nested, go_yaml_block_scalar,
    go_yaml_dom_scalar, go_yaml_double_quoted_scalar, go_yaml_explicit_key_scalar,
    go_yaml_forces_double_quotes, go_yaml_key_is_simple, go_yaml_resolved_tag,
    go_yaml_single_quoted_line_feed, go_yaml_tagged_str_scalar, go_yaml_unicode_separator_scalar,
    resolve_plain_sourced, stream_json_sequence, stream_yaml_sequence, ResolvedScalar, YamlCursor,
    YamlIndex, YamlValue,
};

use super::m2_gate::{can_use_m2_streaming, eval_all_matches_per_document, is_array_of_nodes};
use super::{FrontMatterMode, InputFormat, OnError, OutputFormat, YqCommand};
use crate::cli::front_matter;
use crate::cli::output::{
    self, exit_codes, flush_then_err, ColorScheme, DiagStyle, ErrorSink, InputLocation,
    JsonFormatOpts, LoudFlushWriter, OutSink, Terminator,
};

mod go_yaml_color;
mod input_csv;
mod input_decode;
mod input_ini;
mod input_props;
mod input_toml;
mod input_xml;
mod input_xml_tables;
use go_yaml_color::YamlColorizer;
use input_decode::{TranscodeOptions, TranscodedInput};
use succinctly::text::stream_region::{current_region, StreamRegion};
mod reshape_presentation;
mod source_positions;

/// yq's diagnostics carry no `(at <file>:<line>)` marker, so the yq paths have
/// no location to report — unlike jq, whose marker names the input value (#355).
fn no_location() -> InputLocation {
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
fn absorb_stream_stats(sink: &mut ErrorSink, stats: &succinctly::jq::stream::StreamStats) {
    if let Some(code) = stats.halt {
        sink.request_halt(code);
    } else if let Some(err) = &stats.error {
        sink.report_stream(DiagStyle::Yq, err, &no_location());
    }
}

/// Matches real yq's own message text (Homebrew v4.53.3, live-verified,
/// #1709) for a `-0`/`--nul-output` result whose rendered bytes contain a
/// raw NUL character.
const NUL_OUTPUT_ERROR_MESSAGE: &str =
    "can't serialise value because it contains NUL char and you are using NUL separated output";

/// Adapter to use `std::io::Write` with `core::fmt::Write` methods.
/// This enables streaming JSON output without intermediate String allocation.
struct FmtWriter<W>(W);

impl<W: Write> core::fmt::Write for FmtWriter<W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.write_all(s.as_bytes()).map_err(|_| core::fmt::Error)
    }
}

/// Which re-lexer colors a `--colors` render (#808). A selector rather than
/// a constructed [`Colorizer`], so the uncolored path builds nothing.
#[derive(Clone, Copy, Debug)]
enum ColorSyntax {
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
struct Colorizer {
    lexer: ColorLexer,
    raw: String,
    colored: String,
    /// The part of a result `raw` was written as (#5416), which the streamers announce through
    /// [`current_region`]; YAML only.
    region: StreamRegion,
    /// The text of a leading or trailing region, held until the region ends: yq colors it line
    /// by line, and a write need not end on a line.
    region_text: String,
}

/// How much text [`Colorizer`] collects before coloring and writing it: the
/// size of the `BufWriter` behind the real writer.
const COLOR_BLOCK_BYTES: usize = 8 * 1024;

enum ColorLexer {
    Yaml(Box<YamlColorizer>),
    Json(output::JsonColorizer, Box<ColorScheme>),
}

impl Colorizer {
    fn new(syntax: ColorSyntax) -> Self {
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

    fn write<W: Write>(&mut self, writer: &mut W, s: &str) -> core::fmt::Result {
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
    fn end_result<W: Write>(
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
    fn finish<W: Write>(&mut self, writer: &mut W) -> core::fmt::Result {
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

    fn color(&mut self, s: &str) {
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

    fn drain<W: Write>(&mut self, writer: &mut W) -> core::fmt::Result {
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
enum ColorSink<'a, W: Write> {
    /// `--colors` (#808), unless `-0` needs [`NulCheckedSink`]'s per-result
    /// check first.
    Colored(&'a mut W, Colorizer),
    Direct(FmtWriter<&'a mut W>),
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
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        match self {
            ColorSink::Colored(writer, colorizer) => colorizer.write(*writer, s),
            ColorSink::Direct(w) => w.write_str(s),
            ColorSink::NulChecked(sink) => sink.push(s),
        }
    }
}

/// Threads `stream_cursor!`'s own `$doc_streamed`/`no_doc` state into
/// [`stream_maybe_colored`] for lazy `---` emission (#1709). `None` for
/// JSON output call sites, which have no document-separator concept at
/// all.
struct DocSeparatorArgs<'a> {
    doc_streamed: &'a mut bool,
    no_doc: bool,
}

/// Lazy `---` document-separator state carried inside [`NulCheckedSink`]
/// (#1709). `emit_yaml_doc_separator`'s ordinary eager write (before the
/// body even renders) is wrong for NUL-checked output: verified live
/// against the pinned oracle (Homebrew yq v4.53.3) that real yq does NOT
/// write a document's `---` when that document's *first* result fails the
/// NUL check, even though the document would otherwise structurally
/// produce output -- but DOES keep the separator once at least one earlier
/// result in the same document already flushed clean. So the separator has
/// to be decided at the same per-result granularity as the NUL check
/// itself, not before it.
struct PendingSeparator<'a> {
    /// Mirrors `stream_cursor!`'s own `$doc_streamed`: has any *prior*
    /// document already produced real output. Only ever set, never
    /// cleared, so a document that fails outright doesn't un-flag one that
    /// already succeeded earlier.
    doc_streamed: &'a mut bool,
    no_doc: bool,
    /// Whether this document's own separator question has already been
    /// settled (written, or correctly skipped for `no_doc`/being first) --
    /// distinct from `doc_streamed`, which is global: without this, every
    /// result after the first in the *same* document would see
    /// `doc_streamed` already `true` (set by the first result's own flush)
    /// and try to insert another `---` before itself.
    settled: bool,
}

/// Whether `-0` leaves the line break a header-only document ends in, where `header` is that
/// header without the break (#5721). Uncolored, the NUL always replaces it. With `--colors` a
/// comment line is one colored span that holds its own break (`ESC[90m# c<LF>ESC[0m<NUL>`), so
/// it stays; the `---` marker has none inside its span. One definition for the streaming sink
/// and the DOM route.
fn header_break_stays(header: &str, colored: bool) -> bool {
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
struct NulCheckedSink<'a, W: Write> {
    writer: &'a mut W,
    buf: String,
    /// Where in `buf` each part of a result begins that the streamers wrote as other than the
    /// document (#5416), with which part it is: `buf` is colored after the render, when the
    /// streamers' note of what they were writing is gone.
    regions: Vec<(usize, StreamRegion)>,
    nul_detected: &'a Cell<bool>,
    separator: Option<PendingSeparator<'a>>,
    colorizer: Option<Colorizer>,
}

impl<W: Write> NulCheckedSink<'_, W> {
    /// Buffers `s`, noting the region it was written as when that changes.
    fn push(&mut self, s: &str) -> core::fmt::Result {
        if self.colorizer.is_some() {
            let region = current_region();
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
    fn settle_separator(&mut self) -> core::fmt::Result {
        if let Some(sep) = &mut self.separator {
            if !sep.settled {
                // Reuses the same guard/write/set-flag logic every other
                // terminator mode's separator goes through, rather than
                // hand-duplicating it here (#1709 code review) -- `true`
                // for `will_output` since reaching this point already
                // means this result survived the NUL check.
                // `Terminator::Nul` is a literal, not `self.terminator`:
                // this sink is only ever constructed for that terminator
                // (see its one call site in `stream_maybe_colored`), so a
                // stored field would just be a second name for the same
                // constant.
                emit_yaml_doc_separator(
                    self.writer,
                    sep.doc_streamed,
                    true,
                    sep.no_doc,
                    Terminator::Nul,
                )
                .map_err(|_| core::fmt::Error)?;
                sep.settled = true;
            }
        }
        Ok(())
    }

    /// The end of a `--colors -0` render: the bytes #2004's whole-buffer
    /// version wrote. A render that passed the NUL check writes its document
    /// separator even when it rendered nothing (the colorizer still writes
    /// its reset), and one stopped by a NUL writes nothing more unless an
    /// earlier result was already written -- then its colorizer is finished,
    /// which writes any text a list marker's lookahead still holds.
    fn finish_colored(&mut self, nul_detected: bool) -> core::fmt::Result {
        let wrote_a_result = self.separator.as_ref().map_or(true, |sep| sep.settled);
        if nul_detected && !wrote_a_result {
            return Ok(());
        }
        self.settle_separator()?;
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
    fn drop_header_break(&mut self) {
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
            Some(colorizer) => colorizer.end_result(self.writer, terminator),
            None => terminator
                .write_io(self.writer)
                .map_err(|_| core::fmt::Error),
        }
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
    fn write_result_terminator(&mut self, terminator: Terminator) -> core::fmt::Result {
        match self {
            ColorSink::Colored(writer, colorizer) => colorizer.end_result(*writer, terminator),
            ColorSink::Direct(_) => terminator.write_fmt(self),
            ColorSink::NulChecked(sink) => sink.flush_result(terminator),
        }
    }

    /// Ends a result that is a document with no content (#5721). Its verbatim header already
    /// ends in a line break, so a line-break terminator writes nothing more; a NUL replaces that
    /// break, as yq's does. Only the NUL-checked sink buffers a result, so it is the only one
    /// that can take the break back; the others never carry a NUL terminator over YAML.
    fn end_header_only_result(&mut self, terminator: Terminator) -> core::fmt::Result {
        if terminator != Terminator::Nul {
            return Ok(());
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
trait DispatchResultTerminator {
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
trait AsciiSink: core::fmt::Write {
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

/// Apply `--ascii-output` to a JSON render (#1700).
///
/// Wraps `$sink` in [`AsciiEscapeWriter`] when the flag is set and passes it
/// through untouched when it is not, so the default path keeps exactly the
/// code it had before — no per-write branch, and no extra layer between the
/// M2 streamers and the writer (the `if` costs one predictable test per
/// streaming call, not one per character). `$body` is duplicated across the
/// two arms, but the `--ascii-output` arm streams through one shared
/// `&mut dyn AsciiSink` (#1993), so each streamer is instantiated once for it
/// rather than once per sink type.
///
/// Why the `dyn`: #1983's first version wrapped each sink in a concrete
/// `AsciiEscapeWriter`, which monomorphized every streamer a second time across
/// the six use sites — +108 KB (+1.3%) of release binary on arm64 and +123 KB
/// (+1.1%) on x86_64, and an interleaved A/B of the *default* path reading
/// +0.49% median with all 8 rows slower on a 7950X (`.` and `.[]` over 1 MB and
/// 10 MB `users`/`navigation`, against a control floor of −0.00% / 4-of-8). The
/// shared sink took back 62 KB (arm64) and 74 KB (x86_64) of that and put the
/// 7950X's default path at −1.12% median, 2 of 8 slower, against a −0.03%
/// control floor; the M4 Pro reads +0.18% against a −0.41% floor. The price is a
/// virtual call per write on the `--ascii-output` path itself, +0.8% (M4 Pro)
/// and +0.9% (7950X) median there, which the flag's rarity accepts. The
/// distinct sink types (`ColorSink` five times, the `--inplace` `FmtWriter`
/// once) still each instantiate the default arm, which is the pre-#1983 count;
/// folding the escaping into `ColorSink` itself would remove the rest, at the
/// cost of a branch in every `write_str` of the default path. See
/// `docs/parsing/yaml.md` (O13).
///
/// Escaping the *sink* rather than teaching the streamers an `ascii` flag is
/// sound because of a property of JSON rather than of any particular writer —
/// see [`AsciiEscapeWriter`]'s own comment for that argument. What it buys is
/// that the flag cannot be missed at one of the streamers' three separate
/// string-writing routes (`stream_json_string` and the two quoted-scalar
/// transcoders); what it costs is that every JSON write route *in this file*
/// has to go through this macro instead. Since `can_stream_json_output_style`
/// no longer excludes `--ascii-output`, a route that skipped it would stream
/// raw UTF-8 under the flag.
///
/// Three of the six use sites are reachable — both arms of `stream_cursor!`
/// and `--slurp`'s `stream_json_sequence` — and
/// `test_ascii_output_covers_every_live_json_route_1700` in
/// `tests/yq_cli_tests.rs` pins those against exactly that failure. The other
/// three (the two `stream_json_document` calls and `--inplace`'s direct
/// `FmtWriter`) are in `_ =>` arms this file documents as defensive fallbacks
/// no input reaches, so they carry the wrap without a test to hold it: a
/// probe at each of the six sites showed every non-`--slurp` invocation —
/// file, multi-document, `--inplace` and `-C` alike — landing on the identity
/// arm. Wrap them anyway; #757's lesson in `docs/compliance/yq/limitations.md`
/// is that routes move, and this is the loss such a move would cause.
macro_rules! json_ascii {
    ($ascii:expr, $sink:expr, |$out:ident| $body:expr) => {{
        let sink = $sink;
        if $ascii {
            let mut escaped = AsciiEscapeWriter::new(sink);
            let mut shared: &mut dyn AsciiSink = &mut escaped;
            let $out = &mut shared;
            $body
        } else {
            let $out = sink;
            $body
        }
    }};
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
fn stream_maybe_colored<W: Write, T>(
    writer: &mut W,
    use_color: bool,
    terminator: Terminator,
    separator: Option<DocSeparatorArgs<'_>>,
    syntax: ColorSyntax,
    render: impl FnOnce(&mut ColorSink<'_, W>) -> Result<T, StreamFailure>,
) -> anyhow::Result<Result<T, EvalError>> {
    if use_color && !(terminator == Terminator::Nul && separator.is_some()) {
        let mut sink = ColorSink::Colored(writer, Colorizer::new(syntax));
        let rendered = render(&mut sink);
        let ColorSink::Colored(writer, mut colorizer) = sink else {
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
        let sink_state = NulCheckedSink {
            writer,
            buf: String::new(),
            regions: Vec::new(),
            nul_detected: &nul_detected,
            separator: separator.map(|s| PendingSeparator {
                doc_streamed: s.doc_streamed,
                no_doc: s.no_doc,
                settled: false,
            }),
            colorizer: use_color.then(|| Colorizer::new(syntax)),
        };
        let mut sink = ColorSink::NulChecked(sink_state);
        let rendered = render(&mut sink);
        let ColorSink::NulChecked(mut sink_state) = sink else {
            unreachable!("stream_maybe_colored always constructs ColorSink::NulChecked here")
        };
        // The identity path leaves exactly one un-flushed result in the
        // buffer -- `stream_yaml_as_document`/`stream_json_as_document`
        // have no per-result callback to flush through `write_result_
        // terminator`, unlike the evaluated multi-result path, whose own
        // `on_value` calls already drained the buffer via `flush_result`
        // before `render` ever returns. A no-op there.
        //
        // Flushed even on a `StreamFailure::Decode` (#1709 code review):
        // whatever rendered into the buffer before a mid-stream decode
        // failure is still real, already-checked content, and this file's
        // own established keep-the-prefix-and-diagnose trade (#1641/#1679,
        // this function's own doc comment above) says to write it rather
        // than silently drop it. Only a genuine write failure
        // (`StreamFailure::Fmt`) means the underlying writer itself is
        // already broken, with nothing left to safely flush.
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
            rendered = match sink_state.finish_colored(nul_detected.get()) {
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
        let mut sink = ColorSink::Direct(FmtWriter(writer));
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
fn stream_or_report<W: Write>(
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
fn report_stream_decode_failure(sink: &mut ErrorSink, err: &EvalError) {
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

/// Evaluation context for passing variables to the jq evaluator.
#[derive(Debug, Default)]
pub struct EvalContext {
    /// Named arguments from --arg, --argjson
    pub named: IndexMap<String, OwnedValue>,
}

/// Resolve `OutputFormat::Auto` against a concrete `InputFormat` (#1493):
/// real yq's `-o=auto` matches the input's own format -- YAML input stays
/// YAML, JSON input becomes JSON. Anything already concrete passes through
/// unchanged. `InputFormat::Auto` shouldn't reach here in practice
/// (`resolve_input_format`/`detect_format_from_path` already resolve it
/// before any source reaches this point), but it's handled the same as
/// `InputFormat::Yaml` (Yaml is the safer default of the two either way).
/// Real yq's own "nothing to match" case (`--null-input`, `--raw-input`,
/// mixed-format `--slurp`) also defaults to Yaml -- confirmed live: `yq -n
/// -p=json '{}' -o=auto` still prints YAML (with a backwards-compatibility
/// warning), not JSON, so callers with no per-source `InputFormat` of their
/// own should resolve against `InputFormat::Yaml` here too, not skip the
/// call.
fn resolve_output_format(output_format: OutputFormat, input_format: InputFormat) -> OutputFormat {
    if output_format != OutputFormat::Auto {
        return output_format;
    }
    match input_format {
        InputFormat::Json => OutputFormat::Json,
        InputFormat::Yaml | InputFormat::Auto | InputFormat::Kyaml => OutputFormat::Yaml,
        // Not reached: `run_yq_inner` resolves `-o auto` and reads a string format as JSON before
        // anything asks (#6925); answered as `-o auto` would for it.
        InputFormat::Base64 => OutputFormat::Base64,
        InputFormat::Uri => OutputFormat::Uri,
        InputFormat::Props => OutputFormat::Props,
        InputFormat::Csv => OutputFormat::Csv,
        InputFormat::Tsv => OutputFormat::Tsv,
        InputFormat::Ini => OutputFormat::Ini,
        InputFormat::Xml => OutputFormat::Xml,
        InputFormat::Toml => OutputFormat::Toml,
    }
}

/// Output configuration
#[derive(Clone)]
struct OutputConfig {
    output_format: OutputFormat,
    compact: bool,
    raw_output: bool,
    nul_output: bool,
    /// No terminator after a result (#6850): `-o=props` and the other encoders end a result
    /// themselves, or (`base64`, `uri`) not at all.
    join_output: bool,
    ascii_output: bool,
    sort_keys: bool,
    /// No `---` between results: `-N`, or a filter whose results yq builds with no document
    /// (#7019).
    no_doc: bool,
    /// `-N` itself, which also drops the `---` lines of a document's preamble (#2795). Apart from
    /// `no_doc` because a filter of fresh results keeps them, as yq does (#7019 review).
    no_doc_flag: bool,
    indent_str: String,
    /// `-c`: a block sequence under a mapping key is indented by the step less two columns
    /// (#7025).
    compact_seq_indent: bool,
    use_color: bool,
    /// A JSON-sourced float never keeps a decimal point in output,
    /// computed or not, `-o=json` or `-o=yaml`, compact or pretty (#978,
    /// confirmed live against yq v4.53.3: `-p json '. + 1'` on `1.0` gives
    /// `2` in every output mode, where the same computation on genuine
    /// YAML input keeps `2.0` under pretty `-o=json`). The cursor-native
    /// evaluator (#1398) no longer routes JSON input through a text
    /// round-trip that happened to erase the decimal point as a side
    /// effect (`evaluate_input`'s reindex bridge), so this flag makes the
    /// override explicit instead of relying on that accident. Per-input-
    /// source, not global: set by the caller for the specific file/stream
    /// currently being formatted, since `--input-format auto` can mix
    /// JSON and YAML sources in one invocation.
    ///
    /// Also the DOM writer's "this text is JSON" flag for typing a string (#3588): a
    /// JSON key or value is always a string, so it takes go-yaml's quoting, where a
    /// YAML document's key or plain scalar spelled like a number, bool, null or
    /// timestamp is echoed as it was written. Named for its first use.
    json_sourced_floats: bool,
}

impl OutputConfig {
    fn from_args(args: &YqCommand) -> Self {
        // Shares the jq runner's precedence, documented on `resolve_color`.
        let use_color = crate::cli::env_config::resolve_color(
            // #7051: yq's `-C` beats `-M` whatever their order, where jq's `-M` wins.
            crate::cli::env_config::ColorChoice::from_flags_force_color_wins(
                args.monochrome_output,
                args.color_output,
            ),
            crate::cli::env_config::no_color_from_env(),
            std::io::stdout().is_terminal(),
        );

        // Compact output when indent is 0 (yq-compatible)
        let compact = args.indent == 0;

        // `args.output_format` itself. `run_yq_inner` has already resolved an `Auto` from the CLI
        // against the run's first file (#6703), so this branch and `Self::for_source` below (#1493)
        // serve a caller that builds the config from an unresolved `Auto`, which is why they stay.
        // An explicit `-p=json` makes `-o auto` YAML (#5721, yq v4.53.3: `-p=json -o auto .`
        // prints YAML, with a backwards-compatibility warning): yq's `auto` reads the output
        // file's extension, and `-p` given keeps the old YAML default instead.
        let output_format =
            if args.output_format == OutputFormat::Auto && args.input_format == InputFormat::Json {
                OutputFormat::Yaml
            } else {
                args.output_format
            };
        let indent_str = Self::compute_indent_str(args, output_format);

        Self {
            output_format,
            compact,
            // Neither `-0` (#1996) nor `-j` (real yq's `--tojson`, #1731) implies `-r`: JSON
            // output keeps its quotes and escapes unless `-r` is explicit.
            raw_output: args.raw_output,
            nul_output: args.nul_output,
            join_output: args.output_encoder_joins,
            ascii_output: args.ascii_output,
            sort_keys: args.sort_keys,
            no_doc: args.no_doc,
            no_doc_flag: args.no_doc,
            indent_str,
            compact_seq_indent: args.yaml_compact_seq_indent,
            use_color,
            json_sourced_floats: false,
        }
    }

    /// The YAML width table itself -- `0 -> 4`, `1 -> 2`, `2..=9 -> n`,
    /// `>= 10 -> 2` -- is `IndentSpec::for_yaml`'s rule (#1486, #1575,
    /// #1685, #2606; shared with the M2 streaming fast path's own indent
    /// setup below, previously an independently hand-encoded copy of the
    /// identical formula). `indent_str`
    /// is shared by both formats' DOM emitters (see its use in the JSON
    /// branch of `output_value`), so the clamp only applies when
    /// `output_value` will actually take the YAML branch, i.e.
    /// `effective_output_format == Yaml` exactly -- matching that dispatch's
    /// own condition, not its complement. JSON has no such clamp (verified
    /// live: `-I1 -o=json` genuinely indents 1 space per level in real yq,
    /// and `-I0 -o=json` means compact/flow, handled separately by
    /// `OutputConfig::compact`).
    ///
    /// `--tab` is handled once here rather than delegated to
    /// `IndentSpec::for_yaml`: unlike the clamp, a single tab character
    /// applies to *both* output formats identically, so it belongs at this
    /// shared entry point, not inside the YAML-specific constructor.
    ///
    /// Takes the caller's *effective* format rather than reading
    /// `args.output_format` directly: `Self::from_args` passes
    /// `args.output_format` itself (nothing resolved yet), while
    /// `Self::for_source` passes the per-source *resolved* format, so an
    /// `Auto` that resolves to `Yaml` for a given source still gets the
    /// clamp there, and one that resolves to `Json` doesn't (#1493) --
    /// before that fix, `Auto` was treated as "not YAML" here
    /// unconditionally, since `-o=auto` always rendered JSON regardless of
    /// input format anyway.
    fn compute_indent_str(args: &YqCommand, effective_output_format: OutputFormat) -> String {
        if args.tab {
            return "\t".to_string();
        }
        let width = if effective_output_format == OutputFormat::Yaml {
            IndentSpec::for_yaml(args.indent, false).width
        } else {
            args.indent as usize
        };
        " ".repeat(width)
    }

    /// Per-source override (#1493): resolves `OutputFormat::Auto` against
    /// this specific source's own `InputFormat` (real yq's `-o=auto`
    /// matches the input format, confirmed live), recomputing `indent_str`
    /// to match, and folds in the pre-existing `json_sourced_floats`
    /// override (#978/#1398) for the same reason -- both need the
    /// *specific* source's own format, not the invocation-wide default,
    /// since `--input-format auto` can mix JSON and YAML sources in one
    /// run.
    fn for_source(&self, args: &YqCommand, input_format: InputFormat) -> Self {
        let output_format = resolve_output_format(self.output_format, input_format);
        // Every other field is a plain `Copy` bool -- written out
        // explicitly rather than `..self.clone()`, which would otherwise
        // heap-allocate a throwaway copy of the old `indent_str` only to
        // immediately discard it in favor of the recomputed one below.
        Self {
            output_format,
            compact: self.compact,
            raw_output: self.raw_output,
            nul_output: self.nul_output,
            join_output: self.join_output,
            ascii_output: self.ascii_output,
            sort_keys: self.sort_keys,
            no_doc: self.no_doc,
            no_doc_flag: self.no_doc_flag,
            indent_str: Self::compute_indent_str(args, output_format),
            compact_seq_indent: self.compact_seq_indent,
            use_color: self.use_color,
            json_sourced_floats: input_format == InputFormat::Json,
        }
    }
}

/// Raise if any mapping in `bytes` holds two keys whose *display* spellings
/// collide in a way an `IndexMap<String, _>` cannot represent (#1749),
/// without materializing a single value (#1349).
///
/// Since #2519 the cursor-native evaluator's own materializers raise on
/// such a collision themselves (`resolve_display_key` asks
/// `DocumentValue::display_key_kind`, which `YamlValue` overrides to flag a
/// complex key), so every `-i` filter that materializes the colliding
/// mapping already refuses without this walk. It stays for the filters that
/// lose the key *before* any display-keyed map is built:
/// `-i 'to_entries | from_entries'` turns both complex keys into the plain
/// string `""` (#222), `from_entries` then sees an ordinary duplicate and
/// keeps the last, and without this walk the merged document is written
/// back to the user's file (measured with the call stubbed out, #2519).
///
/// **This shares its classification with [`yaml_to_owned_value`] and must
/// keep doing so**: both call `resolve_display_key` rather than restating
/// the rule, so only the traversal is written twice.
/// `validate_yaml_display_keys_agrees_with_yaml_to_owned_value_1349` pins
/// that the two answer identically.
fn validate_yaml_display_keys(bytes: &[u8], after_bom: bool) -> Result<()> {
    walk_yaml_display_keys(bytes, false, after_bom)
}

/// Refuse a `--inplace` rewrite of a document holding a *complex* mapping key
/// (#3463): `? [1]`, `? {a: 1}`, or a block-sequence key.
///
/// Every route writes such a key back under #222's display spelling `""`, so
/// the file would lose the key with exit 0 (`-i '.'` turned `? [1]\n: v` into
/// `"": v`). Real yq round-trips it. Writing the `? key` form is the real fix
/// and is not attempted here; refusing is the safe direction, the same one
/// #1349/#1749 took for a colliding pair. A single complex key is enough --
/// the collision guard above only sees two -- and the walk is the one
/// [`validate_yaml_display_keys`] runs, keyed on the same
/// `DocumentValue::display_key_kind` flag, so the two cannot disagree about
/// which keys are complex.
///
/// Refuses even a filter whose output omits the key (`-i '.b'`): proving that
/// would mean tracking each output's provenance, and ADR-0018 allows the
/// divergence where matching the reference would corrupt a write.
fn refuse_yaml_complex_keys_for_inplace(
    bytes: &[u8],
    file_path: &str,
    after_bom: bool,
) -> Result<()> {
    walk_yaml_display_keys(bytes, true, after_bom).map_err(|e| {
        if e.downcast_ref::<ComplexKeyRefusal>().is_some() {
            anyhow::anyhow!(
                "refusing to rewrite {file_path} in place: it has a complex mapping key \
                 (`? ...`), which would be written back as \"\" and lose the key"
            )
        } else {
            e
        }
    })
}

/// Marker for [`refuse_yaml_complex_keys_for_inplace`]'s own error, so it can
/// tell its refusal from a parse or nesting-depth error the walk also raises.
#[derive(Debug)]
struct ComplexKeyRefusal;

impl core::fmt::Display for ComplexKeyRefusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("complex mapping key")
    }
}

impl std::error::Error for ComplexKeyRefusal {}

/// [`validate_yaml_display_keys`]'s walk; `refuse_complex` additionally raises
/// [`ComplexKeyRefusal`] once the whole document has been walked and held a
/// complex key (#3463).
fn walk_yaml_display_keys(bytes: &[u8], refuse_complex: bool, after_bom: bool) -> Result<()> {
    fn walk<W: AsRef<[u64]> + Clone>(
        cursor: YamlCursor<'_, W>,
        depth: usize,
        saw_complex: &mut bool,
    ) -> Result<()> {
        // The same limit `yaml_to_owned_value` recurses under; a document
        // deeper than this is refused there rather than overflowing here.
        check_nesting_depth(depth).map_err(|e| anyhow::anyhow!("{e}"))?;
        match cursor.value() {
            YamlValue::Mapping(fields) => {
                let mut seen: IndexMap<String, ()> = IndexMap::new();
                let mut guard = DisplayKeyGuard::default();
                // STYLE-0013: `resolve_display_key` directly, not
                // `DocumentField::checked_key` -- this walks `YamlFields`
                // from a `YamlCursor` (no `DocumentField` to call it on),
                // and YAML has no `,`/`:` member delimiters for the
                // delimiter half to check; only the shared key rule applies.
                for field in fields {
                    // Noted, not raised, so the walk still reaches a second
                    // complex key: a colliding pair keeps the "ambiguous"
                    // diagnostic every other route gives it (#1749/#2519).
                    let key = resolve_display_key(&field.key(), &seen, &mut guard)
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                        // Never `None` for YAML (#222), as in
                        // `yaml_to_owned_value`.
                        .unwrap_or_default();
                    *saw_complex |= field
                        .key()
                        .display_key_kind()
                        .is_some_and(|(_, is_fallback)| is_fallback);
                    seen.insert(key, ());
                    walk(field.value_cursor(), depth + 1, saw_complex)?;
                }
                Ok(())
            }
            YamlValue::Sequence(elements) => {
                let mut rest = elements;
                // `uncons_resolved_cursor`, matching `yaml_to_owned_value`'s
                // own sequence arm and its #835 note.
                while let Some((elem_cursor, next)) = rest.uncons_resolved_cursor() {
                    walk(elem_cursor, depth + 1, saw_complex)?;
                    rest = next;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    let index =
        build_yq_source(bytes, after_bom).map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
    let mut saw_complex = false;
    walk(index.root(bytes), 0, &mut saw_complex)?;
    if refuse_complex && saw_complex {
        return Err(ComplexKeyRefusal.into());
    }
    Ok(())
}

/// Convert a YAML cursor to an OwnedValue for jq evaluation.
///
/// One walk with the library's other materializers (#2664):
/// `eval_generic::to_owned_cursor_at_depth` does the explicit-tag lookup
/// (#224, through an alias #903, on a bare-`-` item #835), the quoted-string
/// short-circuit, the sequence/mapping recursion and the shared
/// `resolve_display_key` guard (#1749/#2519) that this function used to
/// restate by hand.
///
/// This used to materialize a tag-forced float through its own
/// `to_owned_value_for_json_bridge`, which re-spelled `!!float 2` as the
/// literal `2.0` so it would survive [`evaluate_input`]'s reindex round trip
/// as a float (#1176). Since #2902 that round trip writes a bare `Float` as a
/// token that reparses to the same `Float`, so the re-spelling carried nothing
/// and leaked its literal into string builtins instead: `--eval-all '.a |
/// tostring'` on `a: !!float 2` answered `"2.0"` where yq answers `"2"` (and
/// where the default route and every other materializer already did, #1090).
/// Folding onto the library's one walk (#2664) retired it.
fn yaml_to_owned_value<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>) -> Result<OwnedValue> {
    to_owned_yaml_cursor::<YqSemantics, _>(&cursor).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Whether yq's header slurp runs on input number `at` of a run (#6276): on every file, except
/// that `--eval-all` slurps the header of the first file only (`!dec.prefs.EvaluateTogether ||
/// dec.firstFile`). The one definition for every route that gathers an input.
fn glue_leading_marker_for(eval_all: bool, at: usize) -> bool {
    !(eval_all && at > 0)
}

thread_local! {
    /// Whether this run's only document is the empty one [`empty_input_reads_as`] synthesizes
    /// (#5721). That document has no file behind it: `filename` is empty, where a file that
    /// merely holds a line break is named. Set by [`read_input_noting_empty_document`] and by
    /// [`gather_input_sources`], cleared when a run starts, and read by [`file_index_scope_for`].
    static EMPTY_DOCUMENT_RUN: Cell<bool> = const { Cell::new(false) };
}

/// [`empty_input_reads_as`] for the code that reads an input to evaluate it: it records that the
/// run reads the synthesized empty document (#5721).
fn read_input_noting_empty_document(
    bytes: Vec<u8>,
    format: InputFormat,
    input_files: &[String],
    at: usize,
    front_matter: bool,
    glue_leading_marker: bool,
) -> Option<(Vec<u8>, InputFormat, bool)> {
    empty_input_reads_as(
        bytes,
        format,
        input_files,
        at,
        front_matter,
        glue_leading_marker,
    )
    .map(|(bytes, format, synthesized, had_bom)| {
        if synthesized {
            EMPTY_DOCUMENT_RUN.with(|run| run.set(true));
        }
        (bytes, format, had_bom)
    })
}

/// Whether `text` holds one document and no content: blank lines, `#` comment lines and at most
/// one `---` marker line (#5357). A tab or a `\r` is not blank here, so those keep the route they
/// had.
fn holds_no_content(text: &[u8]) -> bool {
    let mut markers = 0;
    for line in text.split(|&b| b == b'\n') {
        let end = line.iter().rposition(|&b| b != b' ').map_or(0, |at| at + 1);
        let line = &line[..end];
        let indent = line.iter().position(|&b| b != b' ').unwrap_or(line.len());
        if line.get(indent).map_or(true, |&b| b == b'#') {
            continue;
        }
        markers += usize::from(line == b"---");
        if line != b"---" || markers > 1 {
            return false;
        }
    }
    true
}

/// Whether `text` is only blank lines and comments, with no `---` or `...` line (#7025): under
/// `--header-preprocess=false` yq prints such an input back as it was, where one with a marker in
/// it is the empty document, as after a byte-order mark.
fn is_header_only(text: &[u8]) -> bool {
    text.split(|&b| b == b'\n').all(|line| {
        let end = line.iter().rposition(|&b| b != b' ').map_or(0, |at| at + 1);
        let line = &line[..end];
        let indent = line.iter().position(|&b| b != b' ').unwrap_or(line.len());
        line.get(indent).map_or(true, |&b| b == b'#')
    })
}

/// Whether yq's YAML decoder reads no document from `text` when no header was set aside from it
/// (#8127): nothing but spaces, line breaks and `#` comments, with no marker line. Such a text is
/// no document in an `--eval-all` run, unlike the `null` it is where the header is set aside.
///
/// Captured against yq v4.53.3. A tab outside a comment is accepted only on a line after the first
/// comment and ahead of another one, and not at all in a text with a Unicode line break; yq fails
/// to read the others, which `false` leaves to the route they had, as it does a control character.
/// A second byte-order mark (the reader drops the first) is read past only where a comment follows
/// it at once or none follows at all, in a text with no Unicode line break; elsewhere yq makes a
/// document of it.
fn yaml_reads_no_document(text: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(text) else {
        return false;
    };
    let refused = |c: char| match c {
        '\t' | '\n' | '\r' => false,
        '\u{fffe}' | '\u{ffff}' => true,
        c => c < ' ',
    };
    if text.chars().any(refused) {
        return false;
    }
    let unicode_break = |c: char| matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}');
    let tabs_after_a_comment = !text.contains(unicode_break);
    let text = match text.strip_prefix('\u{feff}') {
        Some(rest)
            if tabs_after_a_comment
                && (rest.trim_start_matches(' ').starts_with('#') || !rest.contains('#')) =>
        {
            rest
        }
        Some(_) => return false,
        None => text,
    };
    let (mut commented, mut open_tab) = (false, false);
    for line in text.split(|c: char| matches!(c, '\n' | '\r') || unicode_break(c)) {
        let rest = line.trim_start_matches([' ', '\t']);
        let tabbed = line[..line.len() - rest.len()].contains('\t');
        if tabbed && !(commented && tabs_after_a_comment) {
            return false;
        }
        if rest.starts_with('#') {
            (commented, open_tab) = (true, false);
        } else if rest.is_empty() {
            open_tab |= tabbed;
        } else {
            return false;
        }
    }
    !open_tab
}

/// Whether `--eval-all` reads no document from input number `at` of a run, `bytes` being what is
/// left of it after a byte-order mark (`after_bom`) was dropped (#8127).
///
/// For YAML: yq sets the leading comments of the first file aside as a header and makes a document
/// of them ([`glue_leading_marker_for`]); every later file, and a first one that starts with a
/// byte-order mark, goes to its YAML decoder as it is, which finds no document in a file of only
/// comments. Under `--header-preprocess=false` yq makes a document of any file that holds a byte.
///
/// For CSV and TSV, whose `bytes` are the YAML text of the decoded input: yq's decoder reads no
/// document from a file with no record, first or not, which is the one input the transcode writes
/// `null` for (a header alone is `[]`).
fn eval_all_reads_no_document(
    bytes: &[u8],
    format: InputFormat,
    at: usize,
    after_bom: bool,
) -> bool {
    match transcoded_input() {
        Some(TranscodedInput::Csv | TranscodedInput::Tsv) => bytes == b"null\n",
        Some(_) => false,
        None => {
            (!glue_leading_marker_for(true, at) || after_bom)
                && matches!(format, InputFormat::Yaml | InputFormat::Kyaml)
                && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed)
                && yaml_reads_no_document(bytes)
        }
    }
}

/// The index of a YAML source `succinctly yq` reads (#5357): `had_bom` is whether a byte-order mark
/// was dropped from its front, which leaves yq no header to set aside (see
/// [`YamlIndex::build_yq_after_bom`]).
fn build_yq_source(
    bytes: &[u8],
    had_bom: bool,
) -> Result<YamlIndex<Vec<u64>>, succinctly::yaml::YamlError> {
    let mut index = if had_bom {
        YamlIndex::build_yq_after_bom(bytes)
    } else {
        YamlIndex::build_yq(bytes)
    }?;
    // #7031: the text a `-p props` run reads records the quoting its transcode chose, where yq's
    // properties nodes have none.
    if transcoded_input() == Some(TranscodedInput::Props) {
        index.mark_style_less();
    }
    Ok(index)
}

/// `bytes` and `had_bom` for a source the streaming routes index (#5357). With no header, a text
/// that holds no content is yq's one empty document, which it prints as a blank line (the comments
/// of a comment-only one are lost with the mark in front of them), where an index of such a text
/// prints nothing or its comment. A line break is the empty document the header route prints as
/// exactly that.
fn settle_bom_source(bytes: Vec<u8>, had_bom: bool) -> (Vec<u8>, bool) {
    if had_bom && !bytes.is_empty() && holds_no_content(&bytes) {
        (b"\n".to_vec(), false)
    } else {
        (bytes, had_bom)
    }
}

/// Tells an index built from the empty document the run made up that it was (#5008).
fn note_synthesized_empty<W: AsRef<[u64]>>(index: &mut YamlIndex<W>) {
    if EMPTY_DOCUMENT_RUN.with(Cell::get) {
        index.mark_synthesized_empty();
    }
}

/// The per-file origin scope for input number `file_index` (#2427), except that the synthesized
/// empty document has no file (#5721): no scope makes `filename` answer `""`, and `file_index`
/// and `document_index` fall back to the `0` yq gives it.
fn file_index_scope_for(file_index: usize) -> Option<jq::FileIndexScope> {
    (!EMPTY_DOCUMENT_RUN.with(Cell::get)).then(|| jq::enter_file_index_scope(file_index))
}

/// `--eval-all` takes each document's origin from the list it evaluates, not from a per-file scope,
/// so for the synthesized empty document it empties the name table instead (#5721): the document
/// keeps its file number `0`, and `filename` finds no name for it.
fn eval_all_names_scope() -> Option<jq::FileNamesScope> {
    EMPTY_DOCUMENT_RUN
        .with(Cell::get)
        .then(|| jq::enter_file_names_scope(Vec::new()))
}

/// How an input with no document in it is read (#4099): yq reads no document from it, except that a
/// run which read no document at all evaluates once against one empty document (`printf '' | yq
/// '.a'` is `null`, `.a = 1` is `a: 1`, and so is `yq '.a' empty.yaml`). `None` is "skip this input".
///
/// The empty document is the one an input holding a line break is: YAML's, whatever format the
/// input was read as (#5478). yq reads an empty or whitespace-only `-p=json` input as the same
/// document, not as a JSON `null`: it prints as a blank line, `[.]` is `-`, and only a JSON
/// output spells it `null`. The format that comes back is therefore `Yaml` for a JSON input that
/// held no document, and `format` otherwise. An input that is not empty is returned as read; so
/// is an empty one under `--front-matter`, whose own error stands. `at` is the input's place
/// among `input_files` (0 for stdin with none). An empty input that is not the run's first
/// counts as the empty document only when every input is a file holding no document; `-` cannot
/// be known to be empty before it is read, so a run mixing it with empty files reads nothing from
/// those (`--eval-all` settles that once everything is read, [`gather_input_sources`]).
///
/// The last two elements are whether the document is that synthesized empty one (the input held
/// none), not one the input spelled, and whether a UTF-8 byte-order mark was dropped from the
/// front of a YAML input that still holds a document (#5357), which yq reads as an input with no
/// header (see [`YamlIndex::build_yq_after_bom`]).
fn empty_input_reads_as(
    mut bytes: Vec<u8>,
    format: InputFormat,
    input_files: &[String],
    at: usize,
    front_matter: bool,
    glue_leading_marker: bool,
) -> Option<(Vec<u8>, InputFormat, bool, bool)> {
    let mut had_bom = false;
    // #7025: `--header-preprocess=false` reads every YAML input as one with no header, the
    // reading a byte-order mark gives (see below): no leading text is slurped, and no break
    // after a leading `--- text` line is lost.
    let header_off = !HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed);
    let glue_leading_marker = glue_leading_marker && !header_off;
    // #5356: yq reads past a UTF-8 byte-order mark at the front of a YAML stream, each file
    // being a stream of its own; it was becoming part of the first key. A JSON document with
    // one is `invalid character 'ï'` in yq, so JSON keeps its mark and is refused as before.
    // Done here, where every route's bytes pass before anything is indexed, and ahead of the
    // emptiness test: a file that is only the mark reads as an empty one.
    if format != InputFormat::Json {
        let bom_len = crate::cli::front_matter::leading_bom_len(&bytes);
        bytes.drain(..bom_len);
        had_bom = bom_len > 0;
        // #6276: the break after a leading `--- text` line is lost to yq's header slurp. Not under
        // `--front-matter`, whose own extraction reads the input first and was not captured, and
        // not after a byte-order mark, which leaves yq no header to slurp (`--- x` / `y` is `"x y"`).
        if !front_matter && glue_leading_marker && !had_bom {
            if let Some(glued) = succinctly::yaml::glue_after_leading_marker_text(&bytes) {
                bytes = glued;
            }
        }
    } else if bytes.contains(&0) {
        // #5721: yq's JSON reader stops at the first NUL (`printf '\0' | yq -p=json .` is the
        // empty document, `1<NUL>2` is `1`); the rest of the input is never read. The
        // `contains` probe is std's word-at-a-time byte search: a byte-by-byte `position` here
        // cost +8% instructions on `users_yq_keys_unsorted` (a 2 MB JSON file) in the perf guard.
        if let Some(nul) = bytes.iter().position(|&b| b == 0) {
            bytes.truncate(nul);
        }
    }
    if !holds_no_document(&bytes, format) || front_matter {
        // Under `--front-matter` the extraction reads the input first, and a BOM there was not
        // captured: it keeps the header model it had.
        let no_header =
            had_bom || (header_off && format == InputFormat::Yaml && !is_header_only(&bytes));
        return Some((bytes, format, false, no_header && !front_matter));
    }
    // `at == 0` first: it settles every input but the first without opening a file.
    (at == 0
        && (input_files.len() <= 1
            || input_files
                .iter()
                .all(|file| input_file_holds_no_document_bytes(file, format))))
    .then(|| {
        let (bytes, format) = synthesized_empty_document(format);
        (bytes, format, true, false)
    })
}

/// The empty document a run that reads none evaluates against, in a run reading `format` (#4099):
/// the one an input holding a line break is, and YAML's for a JSON run (#5478).
fn synthesized_empty_document(format: InputFormat) -> (Vec<u8>, InputFormat) {
    let format = match format {
        InputFormat::Json => InputFormat::Yaml,
        other => other,
    };
    (b"\n".to_vec(), format)
}

/// Whether `byte` is whitespace to yq's JSON reader (#5478): a space, tab, line feed or carriage
/// return. A form feed, vertical tab, no-break space or byte-order mark is not, and is refused.
/// The same four bytes jq's lexer skips, so the one definition is `jq_runner`'s.
fn is_json_whitespace(byte: u8) -> bool {
    crate::cli::jq_runner::is_json_whitespace(char::from(byte))
}

/// Whether `bytes` hold no document as `format` reads them (#5478): nothing at all, or, for JSON,
/// nothing but whitespace. yq answers a whitespace-only JSON input exactly as it does an empty
/// one (`printf '  \n' | yq -p=json .` is the empty document), while a YAML input of only blanks is
/// a document of its own.
fn holds_no_document(bytes: &[u8], format: InputFormat) -> bool {
    bytes.is_empty()
        || (format == InputFormat::Json && bytes.iter().copied().all(is_json_whitespace))
}

/// The format `-o auto` resolves against for a gathered source of `source` format (#5478).
///
/// A JSON input that held no document is read as YAML's empty document (see
/// [`empty_input_reads_as`]), but yq still answers `-o auto` from the input it was given: JSON
/// (an explicit `-p=json` is the exception, #5721: `OutputConfig::from_args` already made it YAML).
/// Every source of a run is read in the run's own format (#4394), so a `Yaml` source in a JSON
/// run can only be that document, or one `--front-matter` forced to YAML, which keeps YAML.
fn output_basis_format(
    args: &YqCommand,
    input_files: &[String],
    source: InputFormat,
) -> InputFormat {
    if source == InputFormat::Yaml
        && args.front_matter.is_none()
        && resolve_run_input_format(args.input_format, input_files) == InputFormat::Json
    {
        InputFormat::Json
    } else {
        source
    }
}

/// Whether `file` is a regular file with no document in it as `format` reads it (#5478): for JSON
/// that is nothing but whitespace (scanned until the first byte that is not, so a large file is
/// not read whole); otherwise nothing in it but, at most, a byte-order mark (#5356), which is not
/// data, so a file of only that is as empty as a zero-byte one.
fn input_file_holds_no_document_bytes(file: &str, format: InputFormat) -> bool {
    // An empty input decodes to the empty string, which is a document; a props file is decoded
    // whole, so only an empty one holds no document, a byte-order mark being a key (#6925).
    if let Some(format) = transcoded_input() {
        return !format.empty_is_document()
            && std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() == 0);
    }
    let Ok(metadata) = std::fs::metadata(file) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if format == InputFormat::Json {
        return std::fs::File::open(file).is_ok_and(|mut f| {
            let mut chunk = [0u8; 8192];
            loop {
                match f.read(&mut chunk) {
                    Ok(0) => return true,
                    // A NUL ends yq's JSON input (#5721): what follows it is never read.
                    Ok(n) if chunk[..n].contains(&0) => {
                        let end = chunk[..n].iter().position(|&b| b == 0).unwrap_or(n);
                        return chunk[..end].iter().copied().all(is_json_whitespace);
                    }
                    Ok(n) if chunk[..n].iter().copied().all(is_json_whitespace) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    _ => return false,
                }
            }
        });
    }
    metadata.len() == 0
        || (metadata.len() == crate::cli::front_matter::UTF8_BOM.len() as u64
            && std::fs::read(file).is_ok_and(|bytes| {
                crate::cli::front_matter::leading_bom_len(&bytes) == bytes.len()
            }))
}

/// Whether this run is `-n`, which reads nothing and evaluates against yq's empty node (#7052).
/// That node is the one an input holding no document is, so the run reads an empty stdin
/// (`yq -n .` and `printf '' | yq .` print the same blank line). Set once by [`run_yq_inner`];
/// stdin is then never touched, so `-n` cannot block on a terminal.
static NULL_INPUT_IS_EMPTY_STDIN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn null_input_is_empty_stdin() -> bool {
    NULL_INPUT_IS_EMPTY_STDIN.load(std::sync::atomic::Ordering::SeqCst)
}

/// Read input from stdin as bytes, decoded when the run reads a string format (#6925).
fn read_stdin() -> Result<Vec<u8>> {
    if null_input_is_empty_stdin() {
        return decode_transcoded_input(Vec::new(), "-");
    }
    let mut buffer = Vec::new();
    std::io::stdin()
        .read_to_end(&mut buffer)
        .context("failed to read from stdin")?;
    decode_transcoded_input(buffer, "-")
}

/// The run's transcoded input format (#6925), set once by [`run_yq_inner`]: `-p base64` / `-p uri`
/// read every input through yq's decoder and then as the JSON string holding the result, and
/// `-p props` as the YAML text of the document yq decodes.
static TRANSCODED_INPUT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn transcoded_input() -> Option<TranscodedInput> {
    TranscodedInput::from_code(TRANSCODED_INPUT.load(std::sync::atomic::Ordering::SeqCst))
}

/// `--properties-array-brackets`, which yq's properties decoder reads as well as its encoder
/// (`name[0]` is a name and an index, #6925).
static PROPS_ARRAY_BRACKETS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// `--csv-separator` (a byte), `--csv-auto-parse` and `--tsv-auto-parse`, which `-p csv` and
/// `-p tsv` read (#6925).
static CSV_SEPARATOR: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(b',');
/// `--unwrapScalar=false` over YAML output (#7093): a scalar result is printed as the node it is, with its
/// own style and comments, where yq's default unwraps it to its bare text. Set once from the flags.
static WRAP_SCALARS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CSV_AUTO_PARSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static TSV_AUTO_PARSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether the run writes TOML (`-o toml`, or `-i` on a `*.toml` file): `-p toml` then places each comment
/// where yq's TOML encoder reads it (#7170).
static TOML_OUTPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--ini-preserve-quotes`, which `-p ini` reads (#6925).
static INI_PRESERVE_QUOTES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The flags `-p xml` reads (#6925), set once from the arguments.
static XML_INPUT_OPTIONS: std::sync::Mutex<Option<input_xml::XmlOptions>> =
    std::sync::Mutex::new(None);

/// Whether an empty input reads as a document: under a string format it is the empty string.
fn empty_input_is_transcoded_document() -> bool {
    transcoded_input().is_some_and(TranscodedInput::empty_is_document)
}

/// The decoder of `-p props|csv|tsv|xml` over a string or a file, for `from_props`, `from_csv`,
/// `from_tsv`, `from_xml`, `load_props` and `load_xml` (#6998): the flags of the run apply, as in yq.
fn yq_text_decoder(codec: jq::TextCodec, bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let format = match codec {
        jq::TextCodec::FromProps => TranscodedInput::Props,
        jq::TextCodec::FromCsv => TranscodedInput::Csv,
        jq::TextCodec::FromTsv => TranscodedInput::Tsv,
        jq::TextCodec::FromXml => TranscodedInput::Xml,
        jq::TextCodec::ToXml => return Err("to_xml is an encoder".to_string()),
    };
    let xml = XML_INPUT_OPTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    format.transcode(
        bytes,
        &TranscodeOptions {
            xml: xml.as_ref(),
            array_brackets: PROPS_ARRAY_BRACKETS.load(std::sync::atomic::Ordering::SeqCst),
            csv_separator: char::from(CSV_SEPARATOR.load(std::sync::atomic::Ordering::SeqCst)),
            csv_auto_parse: CSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
            tsv_auto_parse: TSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
            ini_preserve_quotes: INI_PRESERVE_QUOTES.load(std::sync::atomic::Ordering::SeqCst),
            toml_output: false,
        },
    )
}

/// How many files a run has read with `-p xml`: the comments the decoder gave a document are the encoder's
/// only when the run read that one (#7212).
static XML_INPUTS_READ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A file read with `-p xml`: its YAML text, and its decoder comments registered for the XML encoder.
fn decode_xml_input(
    raw: &[u8],
    xml: Option<&input_xml::XmlOptions>,
    name: &str,
) -> Result<Vec<u8>> {
    let defaults;
    let xml = match xml {
        Some(xml) => xml,
        None => {
            defaults = input_xml::XmlOptions::default();
            &defaults
        }
    };
    let (text, comments) = input_xml::transcode_with_comments(raw, xml)
        .map_err(|message| anyhow::anyhow!("bad file '{name}': {message}"))?;
    let first = XML_INPUTS_READ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
    jq::set_xml_decoder_comments(first.then_some(comments));
    Ok(text)
}

/// `raw`, read from the input yq names `name` (`-` for stdin), as the run reads it: under a
/// transcoded input format the text it decodes to, or yq's `bad file '<name>': ...` when it does
/// not decode (#6925). Every other run reads the bytes as they are.
fn decode_transcoded_input(raw: Vec<u8>, name: &str) -> Result<Vec<u8>> {
    match transcoded_input() {
        None => Ok(raw),
        Some(format) => {
            let xml = XML_INPUT_OPTIONS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if format == TranscodedInput::Xml {
                return decode_xml_input(&raw, xml.as_ref(), name);
            }
            format
                .transcode(
                    &raw,
                    &TranscodeOptions {
                        xml: xml.as_ref(),
                        array_brackets: PROPS_ARRAY_BRACKETS
                            .load(std::sync::atomic::Ordering::SeqCst),
                        csv_separator: char::from(
                            CSV_SEPARATOR.load(std::sync::atomic::Ordering::SeqCst),
                        ),
                        csv_auto_parse: CSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
                        tsv_auto_parse: TSV_AUTO_PARSE.load(std::sync::atomic::Ordering::SeqCst),
                        ini_preserve_quotes: INI_PRESERVE_QUOTES
                            .load(std::sync::atomic::Ordering::SeqCst),
                        toml_output: TOML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst),
                    },
                )
                .map_err(|message| anyhow::anyhow!("bad file '{name}': {message}"))
        }
    }
}

/// Read input from stdin as a string.
fn read_stdin_string() -> Result<String> {
    if null_input_is_empty_stdin() {
        return Ok(String::new());
    }
    let mut buffer = String::new();
    std::io::stdin()
        .read_to_string(&mut buffer)
        .context("failed to read from stdin")?;
    Ok(buffer)
}

/// Whether a `-` file argument has already read stdin (#4367).
static STDIN_FILE_ARGUMENT_READ: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether `path` is the `-` file argument, which real yq reads from stdin (its help: "use '-'
/// as a filename to pipe from STDIN", #4367).
fn is_stdin_file_argument(path: &Path) -> bool {
    path == Path::new("-")
}

/// Whether `path` is a `-` file argument that stdin has already been read for (#4367): yq reads
/// the stream for the first and finds it drained for a second, which contributes no document
/// (`yq '.' - -` prints one), so the per-file loops skip it.
///
/// Under a string input format a drained `-` is not skipped: yq's decoder reads the empty stream as
/// the empty string, a document (#6925).
fn is_drained_stdin_file_argument(path: &Path) -> bool {
    is_stdin_file_argument(path)
        && !empty_input_is_transcoded_document()
        && STDIN_FILE_ARGUMENT_READ.load(std::sync::atomic::Ordering::SeqCst)
}

/// Read stdin as the contents of a `-` file argument (#4367). Stdin is read once: yq reads the
/// stream for the first `-` and a second one finds it drained, so it contributes an empty
/// source (`yq '.' - -` prints one document).
fn read_stdin_file_argument() -> Result<Vec<u8>> {
    if STDIN_FILE_ARGUMENT_READ.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return decode_transcoded_input(Vec::new(), "-");
    }
    read_stdin()
}

/// Read input from a file; a `-` argument reads stdin like yq's (#4367).
fn read_file(path: &Path) -> Result<Vec<u8>> {
    if is_stdin_file_argument(path) {
        return read_stdin_file_argument();
    }
    let raw =
        std::fs::read(path).with_context(|| format!("failed to read file: {}", path.display()))?;
    decode_transcoded_input(raw, &path.display().to_string())
}

/// Substitutes invalid UTF-8 in a `-p json` document when the output is JSON
/// (#1616); every other combination returns `bytes` untouched.
///
/// Real yq's JSON reader turns each invalid byte into U+FFFD, and what it does
/// next depends on the *output* encoder: `-o json` prints the substituted text
/// (`{"a":"x\ufffdy"}`, exit 0), while the YAML encoder refuses to marshal the
/// string (`yaml: cannot marshal invalid UTF-8 data as !!str`). Only the first
/// half needs the bytes rewritten. The refusal is left to the decode error the
/// string already raises when it is printed, which is also what keeps
/// `-p json '.b'` working on a document whose `.a` is bad -- a whole-input
/// refusal here would fail it where yq prints `1`.
///
/// Done on the bytes, before indexing, rather than in `yaml/light.rs`: that
/// scalar decoder is shared with genuine YAML documents, whose rejection
/// (#1242) must stay unconditional and never learns the output format.
///
/// The index is built over the substituted buffer, so a byte offset
/// (`at_offset`) counts each replacement as three bytes.
fn substitute_json_utf8(
    bytes: Vec<u8>,
    format: InputFormat,
    output_format: OutputFormat,
) -> Vec<u8> {
    if format != InputFormat::Json
        || resolve_output_format(output_format, format) != OutputFormat::Json
        || succinctly::text::utf8::validate_utf8(&bytes).is_ok()
    {
        return bytes;
    }
    succinctly::text::utf8::substitute_invalid_utf8_per_byte(&bytes)
}

/// Where [`split_json_values`] cut a `-p json` input, and where it stopped.
struct JsonValueSplit {
    /// `(start, end)` of each top-level value, in order.
    pieces: Vec<(usize, usize)>,
    /// The offset of the first byte that does not start a value (or whose value never ends);
    /// `None` when the whole input was consumed.
    stopped_at: Option<usize>,
}

/// Cuts a `-p json` input into its top-level values (#2839).
///
/// Real yq reads JSON with a decoder it calls until the input is drained, so `1 2`,
/// `{"a":1}{"a":2}`, `[1][2]` and even `true: 1` / `1,2` are two values each, and the filter runs on
/// each. A separator is whatever sits between two values; only whitespace, `,` and `:` are skipped
/// here, anything else stops the cut. Containers and strings are cut by bracket and string depth, a
/// bare token must be a JSON literal, and each piece is meant to be re-read by the strict JSON
/// parser, which rejects a malformed one.
fn split_json_values(bytes: &[u8]) -> JsonValueSplit {
    let is_sep = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b',' | b':');
    let stop = |pieces, at| JsonValueSplit {
        pieces,
        stopped_at: Some(at),
    };
    let mut pieces = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if is_sep(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        match bytes[i] {
            b'{' | b'[' => {
                let mut depth = 0usize;
                while i < bytes.len() {
                    match bytes[i] {
                        b'"' => {
                            i += 1;
                            while i < bytes.len() && bytes[i] != b'"' {
                                i += if bytes[i] == b'\\' { 2 } else { 1 };
                            }
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                if depth != 0 {
                    return stop(pieces, start);
                }
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                if i >= bytes.len() {
                    return stop(pieces, start);
                }
                i += 1;
            }
            b if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.') => {
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'+' | b'.'))
                {
                    i += 1;
                }
                // Only a JSON literal is a value: `foo bar` and `1.2.3` stay the single-value
                // parse's error.
                let token = &bytes[start..i];
                let is_literal = matches!(token, b"true" | b"false" | b"null")
                    || (matches!(token[0], b'-' | b'0'..=b'9')
                        && std::str::from_utf8(token).is_ok_and(|t| t.parse::<f64>().is_ok()));
                if !is_literal {
                    return stop(pieces, start);
                }
            }
            _ => return stop(pieces, start),
        }
        pieces.push((start, i.min(bytes.len())));
    }
    JsonValueSplit {
        pieces,
        stopped_at: None,
    }
}

/// `pieces` of `bytes` as a multi-document stream (`v1\n---\nv2`).
fn join_json_values(bytes: &[u8], pieces: &[(usize, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 5 * pieces.len());
    for (n, &(start, end)) in pieces.iter().enumerate() {
        if n > 0 {
            out.extend_from_slice(b"\n---\n");
        }
        out.extend_from_slice(&bytes[start..end]);
    }
    out
}

thread_local! {
    /// The error that ended a `-p json` stream after at least one good value (#2839): real yq
    /// prints the values it decoded before the bad one and then fails, so the good prefix is
    /// evaluated normally and [`run_yq`] reports this once it is done.
    static JSON_STREAM_TAIL_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Whether an earlier file's stream ended in a bad value, which stops yq from reading any further.
fn json_stream_tail_error_pending() -> bool {
    JSON_STREAM_TAIL_ERROR.with(|e| e.borrow().is_some())
}

/// A `-p json` input whose stream is good up to a bad value: the index over the good prefix, the
/// prefix (the stream when it holds several values, the lone value otherwise) and what is wrong
/// after it (#2839). `None` when not even the first value is good.
fn salvage_json_value_prefix(
    bytes: &[u8],
    split: &JsonValueSplit,
    plain_error: Option<&str>,
) -> Option<(YamlIndex, Vec<u8>, String)> {
    let pieces = &split.pieces;
    let build = |k: usize| {
        let prefix = join_json_values(bytes, &pieces[..k]);
        YamlIndex::build_json_sourced(&prefix)
            .ok()
            .map(|i| (i, prefix))
    };
    // The usual failure is the end of the stream, so try the whole cut first.
    let (good, (index, prefix)) = match build(pieces.len()) {
        Some(found) => (pieces.len(), found),
        None => {
            // A prefix is good only if every value in it is, so this is monotone.
            let (mut lo, mut hi) = (0usize, pieces.len() - 1);
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if build(mid).is_some() {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            (lo, build(lo)?)
        }
    };
    if good == 0 {
        return None;
    }
    let message = match split.stopped_at {
        // The single-value parse's own complaint names what is wrong better than an offset.
        Some(_) if good == pieces.len() && plain_error.is_some() => {
            plain_error.unwrap_or_default().to_owned()
        }
        Some(at) if good == pieces.len() => format!("unexpected content at byte offset {at}"),
        _ => {
            let (start, end) = pieces[good];
            let reason = YamlIndex::build_json_sourced(&bytes[start..end])
                .err()
                .map_or_else(String::new, |e| format!(": {e}"));
            format!("invalid value at byte offset {start}{reason}")
        }
    };
    Some((index, prefix, message))
}

/// [`YamlIndex::build_json_sourced`], reading several top-level values as several documents
/// (#2839). When the input was rewritten, the second element is the stream the index addresses;
/// the caller must evaluate against it instead of `bytes`.
///
/// A stream that turns bad after a good value is cut there, and the error is left for
/// [`run_yq`] to report after the good values have been evaluated -- see
/// [`JSON_STREAM_TAIL_ERROR`].
fn build_json_sourced_streaming(
    bytes: &[u8],
) -> Result<(YamlIndex, Option<Vec<u8>>), succinctly::yaml::YamlError> {
    let salvage = |split: &JsonValueSplit, plain_error: Option<&str>| {
        salvage_json_value_prefix(bytes, split, plain_error).map(|(index, prefix, message)| {
            JSON_STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = Some(message));
            (index, Some(prefix))
        })
    };
    let try_stream = |split: &JsonValueSplit| {
        (split.stopped_at.is_none() && split.pieces.len() > 1)
            .then(|| join_json_values(bytes, &split.pieces))
            .and_then(|stream| {
                YamlIndex::build_json_sourced(&stream)
                    .ok()
                    .map(|index| (index, Some(stream)))
            })
    };
    // An input opening with a scalar (`"a": 1`, `true: 1`, `1 2`) may parse as a YAML mapping or
    // fail, so it is cut into values first; one opening with `{`/`[` is only cut after its
    // single-value parse has failed, so a well-formed object or array pays nothing.
    let opens_container = bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| matches!(b, b'{' | b'['));
    if !opens_container {
        let split = split_json_values(bytes);
        if let Some(found) = try_stream(&split) {
            return Ok(found);
        }
        // The single-value parse reads `1 {"a":` as a YAML mapping; yq prints `1` and fails.
        if split.stopped_at.is_some() && !split.pieces.is_empty() {
            if let Some(found) = salvage(&split, None) {
                return Ok(found);
            }
        }
    }
    match YamlIndex::build_json_sourced(bytes) {
        Ok(index) => Ok((index, None)),
        Err(e) => {
            let split = split_json_values(bytes);
            if let Some(found) = try_stream(&split) {
                return Ok(found);
            }
            if !split.pieces.is_empty() {
                if let Some(found) = salvage(&split, Some(&e.to_string())) {
                    return Ok(found);
                }
            }
            Err(e)
        }
    }
}

/// For a YAML/Auto-format input, always rejects a non-UTF-8 byte stream
/// outright (#1242) -- this half is unconditional, not gated on
/// `--validate`, matching real yq's own refusal of a stray byte. Then, only
/// when `--validate` is set, additionally runs the opt-in strict validator
/// (`succinctly::yaml::validate`) before indexing and, on the first
/// violation, prints a rustc-style diagnostic. Either failure returns the
/// exit code to bail with. The `--validate` half mirrors `sjq --validate`
/// (`jq_runner::validate_json_input`), an opt-in strict check for its own
/// primary format the same way this one is for YAML.
///
/// This function returns `None` unconditionally for `InputFormat::Json`
/// (`-p json`) -- **neither half runs for JSON input**, not "runs
/// elsewhere": `validate_json_input` above is `sjq`'s own flag, reached only
/// from the `jq` subcommand, and is never called from this file. `-p json`
/// has no grammar check, and its encoding handling is the separate
/// [`substitute_json_utf8`], which needs the output format this one does not.
fn yaml_validate_guard(
    input: &[u8],
    format: InputFormat,
    validate: bool,
    filename: Option<&str>,
) -> Option<i32> {
    if !matches!(format, InputFormat::Yaml | InputFormat::Auto) {
        return None;
    }
    // Encoding is checked *unconditionally*, not only under `--validate`
    // (#1242). YAML 1.2 requires a UTF-8/16/32 stream and real yq rejects a
    // document with a stray byte outright (`invalid trailing UTF-8 octet`,
    // exit 1); succinctly used to accept it, index it, and then hand back
    // `null` for the scalar that byte was in -- with `--validate` no help,
    // since the strict validator had no encoding check either. The pass is
    // whole-input SIMD UTF-8 validation, ~1.1 ms on 8.4 MB, so this is the
    // one always-on cost the fix adds; the strict grammar walk below stays
    // opt-in because it is roughly eight times dearer.
    //
    // Wording follows this crate's own `YAML parse error:` convention (see
    // the `YamlIndex::build` failure path) rather than yq's `bad file '-':`
    // shape, which succinctly already diverges from for every other parse
    // error.
    if let Err(err) = succinctly::text::utf8::validate_utf8(input) {
        eprintln!("Error: YAML parse error: {err}");
        return Some(exit_codes::YQ_FAILURE);
    }
    if !validate {
        return None;
    }
    // `Validator` directly, not the top-level `validate()` wrapper: the
    // encoding pass above already confirmed `input` is valid UTF-8, so
    // `validate()`'s own leading `validate_utf8` call (needed for its other
    // caller, `succinctly yaml validate`, which has no such upfront check)
    // would just re-scan the same unmodified buffer for a result already
    // known.
    match succinctly::yaml::validate::Validator::new(input).validate() {
        Ok(()) => None,
        Err(err) => {
            print_yaml_validation_error(&err, input, filename);
            Some(exit_codes::COMPILE_ERROR)
        }
    }
}

/// Print a YAML validation error with a line/column location and a caret snippet.
fn print_yaml_validation_error(
    err: &succinctly::yaml::validate::YamlValidationError,
    input: &[u8],
    filename: Option<&str>,
) {
    let pos = &err.position;
    eprintln!("yq: validation error: {}", err.kind);
    let location = filename.map_or_else(
        || format!("<stdin>:{}:{}", pos.line, pos.column),
        |f| format!("{}:{}:{}", f, pos.line, pos.column),
    );
    eprintln!("  --> {location}");

    let text = String::from_utf8_lossy(input);
    if let Some(line_content) = text.lines().nth(pos.line.saturating_sub(1)) {
        let width = pos.line.to_string().len().max(3);
        let pad = " ".repeat(width + 2);
        eprintln!("{pad}|");
        eprintln!(" {:>width$} | {}", pos.line, line_content, width = width);
        eprintln!("{}| {}^", pad, " ".repeat(pos.column.saturating_sub(1)));
    }
    eprintln!();
}

/// Detect input format from file extension. yq lowercases the extension and matches it against the
/// format names and their aliases (`a.JSON` and `a.j` are JSON, #6925); every other one, and a name
/// with none, is YAML here. The transcoded formats (`a.base64`, `a.uri`, `a.properties`) are decided
/// before this is asked ([`TranscodedInput::for_run`]), and the run then reads as JSON or YAML.
fn detect_format_from_path(path: &Path) -> InputFormat {
    match lowercase_extension(&path.to_string_lossy()).as_deref() {
        Some("json" | "j") => InputFormat::Json,
        _ => InputFormat::Yaml, // Default to YAML
    }
}

/// yq's `FormatStringFromFilename` (#6925): Go's `filepath.Ext`, the text after the last `.` of
/// the name's final component (a name that starts with its only dot included: `.json` is `json`),
/// lowercased, when there is any.
fn lowercase_extension(file: &str) -> Option<String> {
    let name = file.rsplit(std::path::is_separator).next()?;
    let (_, extension) = name.rsplit_once('.')?;
    (!extension.is_empty()).then(|| extension.to_lowercase())
}

/// Get effective input format, resolving Auto to a specific format.
fn resolve_input_format(format: InputFormat, path: Option<&Path>) -> InputFormat {
    match format {
        InputFormat::Auto => path.map_or(InputFormat::Yaml, detect_format_from_path),
        other => other,
    }
}

/// The input format every file of one run is decoded with (#4394). Real yq
/// picks its decoder once, from the *first* file argument's extension
/// (`.json` is JSON; anything else -- `.yaml`, `.yml`, no extension, `-` --
/// is YAML), and reads every file with it: `yq '.a' t.json t.yaml` reads both
/// as JSON, and `yq '.a' t.yaml t.json` reads both as YAML. An explicit
/// `-p` is not looked at. With no file arguments (stdin) it is the same
/// resolution with no path.
fn resolve_run_input_format(format: InputFormat, files: &[String]) -> InputFormat {
    resolve_input_format(format, files.first().map(|f| Path::new(f.as_str())))
}

/// Every document of every source, each with its `(file, document)` origin and
/// whether it came from JSON: the list `--eval-all` evaluates over (#2427).
///
/// Goes through [`parse_input`], so the nesting-depth, colliding-key and
/// stray-comma refusals of the owned-value bridge fire here (#2282). `document`
/// is `--doc`'s global document index.
fn eval_all_documents(
    input_sources: &[GatheredSource],
    document: Option<usize>,
) -> Result<Vec<(OwnedValue, usize, usize, bool)>> {
    let mut all_docs: Vec<(OwnedValue, usize, usize, bool)> = Vec::new();
    let mut global_doc_index: usize = 0;
    for (bytes, format, _, after_bom, file_idx) in input_sources {
        // #2282: `to_owned_canonicalizing_numbers_at_depth` (reached via
        // plain `parse_input` for JSON-sourced input) now reports its
        // own nesting-depth violations as a catchable error rather than
        // panicking -- see that function's own doc comment for why.
        let inputs = parse_input(bytes, *format, *after_bom)?;
        for (doc_idx, input) in inputs.into_iter().enumerate() {
            let should_include = document.map_or(true, |target| target == global_doc_index);
            if should_include {
                all_docs.push((input, *file_idx, doc_idx, *format == InputFormat::Json));
            }
            global_doc_index += 1;
        }
    }
    Ok(all_docs)
}

/// The document `load("name")` reads, with its presentation (#5439): the file as a later file of an
/// `--eval-all` run is read, its header comments heading its first node. `None` for what is not replayed:
/// a name that is not a YAML file, a header a blank line detaches, a comment on the `---` line, or a file
/// that does not read. An anchor or an alias in the file is kept: the result's own soundness pass
/// (`enforce_anchor_soundness`) drops a `*name` its document cannot resolve.
fn load_document_pair(name: &str) -> Option<ResultWithComments> {
    if name.to_ascii_lowercase().ends_with(".json") {
        return None;
    }
    let bytes = std::fs::read(name).ok()?;
    // A comment on the `---` line is the first node's head comment to yq, which the tree below does
    // not carry, so that file keeps the route that prints no comments.
    let marker_comment = bytes
        .split(|b| *b == b'\n')
        .find(|line| !line.iter().all(u8::is_ascii_whitespace))
        .is_some_and(|line| line.starts_with(b"---") && line.contains(&b'#'));
    if header_is_detached(&bytes) || marker_comment {
        return None;
    }
    let mut index = build_yq_source(&bytes, true).ok()?;
    index.render_merges_through_aliases_only();
    note_synthesized_empty(&mut index);
    let root = index.root(&bytes);
    let YamlValue::Sequence(docs) = root.value() else {
        return None;
    };
    let (cursor, _) = docs.uncons_cursor()?;
    to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok()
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
fn eval_all_documents_with_trees(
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
fn apply_front_matter(
    raw_bytes: Vec<u8>,
    resolved_format: InputFormat,
    front_matter: Option<FrontMatterMode>,
    name: &str,
) -> Result<(Vec<u8>, InputFormat, Option<Vec<u8>>)> {
    let Some(mode) = front_matter else {
        return Ok((raw_bytes, resolved_format, None));
    };
    // yq splits any input: one without a complete front matter is read as yq reads it (#6910), so
    // there is no refusal here and the source's name is not needed.
    let _ = name;
    let fm = front_matter::split_front_matter(&raw_bytes);
    // A front matter with no text is yq's empty document, read as an empty input is (#6910).
    let yaml = if fm.yaml.is_empty() {
        b"\n".to_vec()
    } else {
        fm.yaml.to_vec()
    };
    // `process` carries the closing line and the body (`None`: nothing closes the front matter).
    let tail = (mode == FrontMatterMode::Process).then(|| fm.body.map(<[u8]>::to_vec));
    Ok((yaml, InputFormat::Yaml, tail.map(Option::unwrap_or_default)))
}

/// One gathered input source: its bytes, resolved format, (only under
/// `--front-matter=process`) the untouched body carried alongside it, whether a UTF-8
/// byte-order mark was dropped from its front, which leaves yq no header to set aside (#6762),
/// and its position among the file arguments (`0` for stdin with none). A file that holds no
/// document has no source, and yq numbers the files after it by their position on the command
/// line (`yq file_index f1 - - f3` is `0`, `1`, `3`, #4367).
type GatheredSource = (Vec<u8>, InputFormat, Option<Vec<u8>>, bool, usize);

/// Reads each input source -- stdin if `input_files` is empty, else each
/// file in listed order -- applying `--front-matter` (a no-op unless the
/// flag is set, via [`apply_front_matter`]) and resolving its format, then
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
fn gather_input_sources(
    input_files: &[String],
    input_format: InputFormat,
    front_matter: Option<FrontMatterMode>,
    validate: bool,
    output_format: OutputFormat,
    eval_all: bool,
) -> Result<(Vec<GatheredSource>, Option<i32>)> {
    let mut sources = Vec::new();
    let resolved_format = resolve_run_input_format(input_format, input_files);
    if input_files.is_empty() {
        let (raw_bytes, resolved_format, had_bom) = read_input_noting_empty_document(
            read_stdin()?,
            resolved_format,
            input_files,
            0,
            front_matter.is_some(),
            true,
        )
        .unwrap_or_else(|| (Vec::new(), resolved_format, false));
        let (input_bytes, format, body) =
            apply_front_matter(raw_bytes, resolved_format, front_matter, "<stdin>")?;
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
            let Some((raw_bytes, resolved_format, had_bom)) = read_input_noting_empty_document(
                read_file(path)?,
                resolved_format,
                input_files,
                at,
                front_matter.is_some(),
                glue_leading_marker_for(eval_all, at),
            ) else {
                continue;
            };
            let (input_bytes, format, body) =
                apply_front_matter(raw_bytes, resolved_format, front_matter, file_path)?;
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

/// Materializes a `DocumentValue` into an `OwnedValue` the same way
/// `eval_generic::to_owned` does, except every number collapses straight to
/// `Int`/`Float` in this single walk rather than boxing a `NumberLiteral`
/// first. Real yq's own `--input-format json` path never preserves a
/// JSON-sourced number's exact spelling regardless of whether the filter
/// touches it (#978) -- unlike YAML input (#918, correctly preserved) --
/// so this used to be a second full pass here, `canonicalize_json_numbers`,
/// over `to_owned`'s own already-materialized tree (rebuilding every
/// `Array`/`Object` a second time, even subtrees with no numbers at all,
/// just to strip the spelling `to_owned` had just boxed) (#999).
///
/// Kept local to this file rather than added to the shared
/// `eval_generic`/`jq` library, which `to_owned` and every other
/// `DocumentValue` materializer there live in and stay
/// format/tool-agnostic: this is a yq-CLI-specific, `--input-format json`-
/// specific oracle quirk (matching real yq's own number handling, not a
/// property of JSON or of this evaluator in general), and the library's own
/// `to_owned_at_depth` is also called from its internal recursion (YAML
/// explicit-tag resolution), which must keep preserving a document's own
/// number spelling unconditionally -- a `pub`, `DocumentValue`-generic
/// twin living in the library next to it would be reachable (with no
/// compiler guard) by a future YAML or `succinctly jq` call site, silently
/// reintroducing the #918 bug this project was built to avoid (#999
/// review). `OwnedValue::from_number_literal_plain` is the one small,
/// clearly-scoped primitive the library exports for this -- everything
/// else about the walk stays here, matching where `canonicalize_json_numbers`
/// always lived before this fix, just fused into one pass instead of two.
///
/// Returns `Err` when two colliding decode-failure keys (#1642/#1738) would
/// otherwise silently overwrite one another in the same object -- see
/// `eval_generic::to_owned_at_depth`'s identical guard, which this function
/// now shares via [`resolve_display_key`] rather than the hand-rolled
/// `key_display_string` call it used to make (#1738: that gap meant this,
/// the `--input-format json` bridge, was the one materializer PR #1672 never
/// reached).
///
/// Also raises on a #1194/#1677 structurally malformed document (a bare
/// non-string key, an unpaired trailing member, a missing/doubled `,`/`:`,
/// or a value token the semi-index couldn't classify) -- #1975 found this
/// function missing every one of `to_owned_at_depth`'s checks for these,
/// despite this doc comment's own "mirrors ... exactly" claim above.
///
/// Also raises on a trailing stray `,` after a real last child (`[1,]`,
/// `{"a":1,}`, #2243) -- #2262 found this function still missing that
/// check (and #2211's sibling `container_gap_ok` check for a stray `,`
/// with *zero* real children, `[,]`/`{,}`) after #1975 gave it #1677's
/// delimiter check but predates #2211/#2243 landing. Confirmed live and
/// CLI-reachable through `--slurp`/`--eval-all`/`--inplace
/// --input-format json` (this function's only callers):
/// `echo '[1,]' | succinctly yq --slurp --input-format json -o json '.[0]'`
/// used to exit 0 with `1`, where real yq rejects it.
///
/// `eval_generic::to_owned_at_depth` had the identical shape at every level
/// before #2358 closed it there by threading each recursive call's
/// already-resolved child cursor through as the next level's container
/// cursor; #2403 applied the same fix here for every *nested* container.
/// #2781 closed the one case #2403 left: the *true top level* was believed
/// to have no cursor for the container itself to close `[,]`/`{,}` with, but
/// that premise was false -- `parse_input`'s JSON arm already holds the root
/// cursor when it calls this function, it simply was not being passed down.
/// `cursor` is a bare reference, not an `Option`, unlike its
/// `eval_generic::to_owned_at_depth` sibling (which still has genuine `None`
/// callers -- `to_owned`'s own top-level entry point among them): every call
/// site in this file, `parse_input` and every recursive call this function
/// makes for a child alike, always has one now.
fn to_owned_canonicalizing_numbers_at_depth<V: DocumentValue>(
    value: &V,
    cursor: &V::Cursor,
    depth: usize,
) -> Result<OwnedValue, EvalError> {
    // `check_nesting_depth` (256, matching `eval_generic::to_owned_at_depth`
    // exactly), not `assert_value_tree_depth` (384) -- this walks a
    // `DocumentCursor`-backed `V` directly, the same recursion shape
    // `to_owned_at_depth` guards with the tighter limit, not the looser
    // guard the old two-pass code used for its *second* pass over an
    // already-materialized `OwnedValue` tree (#999 review: reusing the
    // looser guard here would have quietly raised the effective limit for
    // `--input-format json` documents from 256 to 384, since this is now
    // the only pass -- there's no first, 256-guarded `to_owned` call ahead
    // of it anymore to bind the real ceiling).
    //
    // #2282: `check_nesting_depth`, the catchable sibling of
    // `assert_nesting_depth` (#1818), not the panicking guard itself --
    // this function's only non-recursive caller (`parse_input`'s JSON arm,
    // #2781) sits ahead of any user filter evaluation, parsing raw external
    // JSON text for `--slurp`/
    // `--eval-all`/`--inplace`. That's CLI-level input parsing, not the
    // evaluator's own hot recursion over an already-parsed value -- the
    // same distinction `jq_runner.rs`'s `json_bytes_to_owned_value_checked`
    // (#1818) already draws for jq mode's own analogous pre-filter parse
    // path, converting an identical panic into a catchable error there for
    // the identical reason. `--slurp`/`--inplace` never reach this call at
    // all (their own M2-fallback `parse_input_m2_parity` pre-check, #2276,
    // rejects nesting past 128 first); `--eval-all` has no such pre-check
    // and was, before this fix, the one remaining path where 257+ levels
    // of JSON nesting reached this line and panicked (exit 101) instead of
    // reporting a clean, catchable error (exit 1) -- confirmed live,
    // `succinctly yq --eval-all --input-format json` on 300 levels of
    // `[...]` nesting used to panic here.
    // A container is held to the ceiling, a scalar is not (#6618), as `eval_generic::to_owned_at_depth`
    // holds them: 256 containers around a scalar read, the 257th is refused.
    Ok(if let Some(fields) = value.as_object() {
        check_nesting_depth(depth)?;
        let mut map = ObjectBuilder::new();
        let mut guard = DisplayKeyGuard::default();
        let mut f = fields;
        let mut is_first = true;
        // #2262: the last real field's own cursor, retained past the loop
        // so the trailing-gap check below (a stray `,` *after* a real last
        // field, `{"a":1,}`) has something to check from -- mirrors
        // `eval_generic::to_owned_cursor_at_depth`'s own `last_field`
        // (#2243).
        let mut last_field: Option<V::Cursor> = None;
        while let Some((field, rest)) = f.uncons() {
            // #1803: `DocumentField::checked_key` -- the key resolution
            // (#1642/#1194) and the `,`/`:` delimiter checks (#1677) as one
            // shared definition, which is exactly what this site needed. It
            // is the walk that has fallen behind twice: #1975 found it
            // dropping undecodable keys *and* missing the delimiter checks
            // its `eval_generic::to_owned_at_depth` sibling had always had,
            // so `--input-format json --slurp`/`--eval-all`/`--inplace` (the
            // only callers of `parse_input`, hence of this function)
            // silently accepted `{"a" 1, "b": 2}` when every other route
            // into the evaluator correctly raised.
            let key = field.checked_key(&f, map.map(), &mut guard, is_first)?;
            // yq keeps a repeated mapping key's earlier entry (ADR-0027, #1344).
            map.push::<YqSemantics>(
                key,
                to_owned_canonicalizing_numbers_at_depth(
                    &field.value,
                    &field.value_cursor,
                    depth + 1,
                )?,
            );
            last_field = Some(field.value_cursor);
            f = rest;
            is_first = false;
        }
        // #1975: the other half of the same gap -- an unpaired trailing
        // child (#1194) that `resolve_display_key`'s per-field loop above
        // never sees at all, matching `eval_generic::to_owned_at_depth`'s
        // identical post-loop check.
        if f.ends_unpaired() {
            return Err(f.malformed_member_error());
        }
        // #2403/#2781: `cursor` is always in hand now (see this function's
        // own doc comment above), so `tail_gap_ok` always takes its
        // `container_tail_gap_ok` arm here, closing #2211's `{,}` gap the
        // same way `eval_generic::to_owned_at_depth` does since #2358.
        tail_gap_ok(Some(cursor), last_field.as_ref(), b'}')?;
        OwnedValue::Object(map.finish())
    } else if let Some(elements) = value.as_array() {
        check_nesting_depth(depth)?;
        let mut items = Vec::new();
        let mut elems = elements;
        let mut is_first = true;
        // #2262: same reasoning as the object arm's own `last_field` above.
        let mut last_elem: Option<V::Cursor> = None;
        while let Some((elem_cursor, rest)) = elems.uncons_cursor() {
            // #1975: matches `eval_generic::to_owned_at_depth`'s array arm --
            // a missing/doubled `,` between elements was silently accepted
            // here too. `element_gap_ok` (`DocumentCursor`, #1597) rather
            // than re-deriving `text_position()`/`expected` inline, unlike
            // that sibling's own still-inline copy (pre-dates the
            // extraction).
            if !elem_cursor.element_gap_ok(is_first) {
                return Err(elem_cursor.malformed_delimiter_error());
            }
            items.push(to_owned_canonicalizing_numbers_at_depth(
                &elem_cursor.value(),
                &elem_cursor,
                depth + 1,
            )?);
            last_elem = Some(elem_cursor);
            elems = rest;
            is_first = false;
        }
        // #2403: same reasoning as the object arm's own check above.
        tail_gap_ok(Some(cursor), last_elem.as_ref(), b']')?;
        OwnedValue::array_from(items)
    } else if value.is_null() {
        OwnedValue::Null
    } else if let Some(b) = value.as_bool() {
        OwnedValue::Bool(b)
    } else if let Some(literal) = value.number_literal() {
        OwnedValue::from_number_literal_plain(&literal)
    } else if let Some(i) = value.as_i64() {
        // #999 review: unlike `as_f64` below (reached by a lenient
        // trailing-/leading-dot span like `5.`/`.5`, pinned by
        // `to_owned_canonicalizing_numbers_falls_back_to_as_f64_for_lenient_spans`; the
        // whole-valued one is the integer there since #6063),
        // this arm is unreachable for JSON specifically -- every lenient
        // span `is_valid_number_rejects_lenient_semi_index_spans`
        // (`json/validate.rs`) enumerates either succeeds via `as_f64` or
        // fails both (live-probed exhaustively: `1.2.3`, `1-2`, `1e`,
        // `1e+`, `-`, empty all materialize `null`, matching `to_owned`'s
        // own behavior for the same inputs). Kept for structural symmetry
        // with `to_owned_at_depth`, which this function otherwise mirrors
        // exactly -- a future `DocumentValue` implementor passed here
        // (there is none today; this function is private to this file)
        // could still reach it.
        OwnedValue::Int(i)
    } else if let Some(f) = value.as_f64() {
        // #2877: a lenient span with no preservable literal that still
        // reads as a *non-finite* number is one of jq's decNumber words
        // (`nan`, `NaN5`, `Infinity`, `-inf`), which `succinctly jq` now
        // admits and real yq's JSON decoder does not (`json: invalid
        // character a as null`, v4.53.3) -- and this materializer has
        // nowhere to put one anyway (a YAML `.nan`/`.inf` real yq then
        // cannot read back). Refused here, at the arm the words reach,
        // rather than by widening the JSON dispatchers' own mode-less
        // decision. A finite one (`+1`, `+.5`) is admitted, like the `007`
        // and `.5` this path already takes. An overflowing *literal*
        // (`1e400`) is the `number_literal` arm above and unchanged.
        if !f.is_finite() {
            return Err(EvalError::decode_failure("not a JSON number"));
        }
        // #6063: a whole-valued span (`5.`, `-0.`, `007.`) is the integer, as yq's JSON reader
        // answers it (`{"n":5.}` is `{"n":5}`), by the one rule the literal route shares
        // (`whole_float_as_int`, #3577): `9223372036854775808.` saturates to `i64::MAX`, `1e19`
        // stays a float. A fractional one (`.5`, `+.5`) stays a float.
        match succinctly::yaml::whole_float_as_int(f) {
            Some(i) => OwnedValue::Int(i),
            None => OwnedValue::Float(f),
        }
    } else if let Some(s) = value.as_str() {
        OwnedValue::String(s.into_owned().into())
    } else if let Some(reason) = value.string_decode_error() {
        // #1975: matches `eval_generic::to_owned_at_depth`'s identical arm
        // (#1247) -- `as_str` above answered `None`, but the value *is* a
        // string token whose bytes just don't decode. This function used to
        // fall all the way to the final `else` for this case, materializing
        // an undecodable string as `null` instead of raising.
        return Err(EvalError::decode_failure(reason));
    } else if value.is_error() {
        // #1975: matches `eval_generic::to_owned_at_depth`'s identical arm
        // (#1194) -- a structurally malformed value (`[xyz123]`, `[tru]`)
        // the semi-index accepted as a span but could not classify as any
        // JSON token. This function used to materialize it as `null`
        // instead of raising the semi-index's own, more specific message.
        // #2286: `decode_failure`, not `new` -- same uncatchable class as
        // every other `is_error()`/`StandardJson::Error` site this issue
        // fixed.
        return Err(EvalError::decode_failure(
            value
                .error_message()
                .unwrap_or("malformed value in document"),
        ));
    } else {
        // Matches `to_owned_at_depth`'s own final `else` arm (#1098) --
        // a genuinely unknown type no format implements today, unaffected
        // by number canonicalization.
        OwnedValue::Null
    })
}

/// The parse-time nesting-depth ceiling `YamlIndex`'s own parser enforces
/// (`src/yaml/parser.rs`'s `MAX_NESTING_DEPTH`) -- kept here as a
/// same-named literal rather than importing that private constant, since
/// this check's only job is parity with what the M2 fast path *would have*
/// rejected, not a shared source of truth the parser itself depends on.
const M2_PARSE_TIME_DEPTH_LIMIT: usize = 128;

/// #2276: whether `cursor`'s subtree nests to `limit` levels or deeper --
/// a pure BP-navigation walk (`first_child`/`next_sibling`/`is_container`,
/// never `.value()`) so it costs nothing beyond pointer-chasing, no scalar
/// decoding, for well-formed input. `depth` counts *containers only*
/// (`[`/`{`), matching `YamlIndex`'s own `enter_nested`, which is called
/// once per opened `[`/`{` and never for a leaf scalar -- a leaf never
/// itself constitutes a nesting level. `limit` also bounds this function's
/// own recursion depth (an early `true` return the moment
/// `depth >= limit`, before ever recursing further), so a large `limit`
/// argument is still safe -- the walk simply hasn't rejected yet by that
/// point, it never recurses *past* it.
///
/// Used by [`parse_input_m2_parity`] at `limit =
/// M2_PARSE_TIME_DEPTH_LIMIT`, for parity with `YamlIndex`'s own
/// parse-time rejection boundary (#2276): `--slurp`'s and `--inplace`'s
/// own DOM fallback (`parse_input`, reached exactly when their M2 fast
/// path declines JSON-sourced input) must reject nesting at least as
/// strictly as the M2 fast path it replaces did -- `YamlIndex::build`'s
/// own parser enforced `M2_PARSE_TIME_DEPTH_LIMIT` at *parse* time,
/// before this fallback existed for JSON input at all. Confirmed live:
/// 128 levels of plain `[...]` nesting is accepted (`nesting_depth`
/// reaches 127 on the innermost bracket, checked before incrementing),
/// only 129+ is rejected -- confirmed against the pre-#2276 binary
/// directly, not assumed from the constant's name alone.
///
/// `--eval-all` needs no equivalent pre-check: unlike `--slurp`/
/// `--inplace`, it never had an M2 fast path of its own to fall back
/// from, so there is no M2-parity boundary for it to match. Its own,
/// unrelated exposure to `to_owned_canonicalizing_numbers_at_depth`'s
/// nesting-depth guard is fixed at the guard itself (#2282) -- see
/// `check_nesting_depth`'s call site in that function's own doc comment.
fn json_nested_past_depth_limit<W: AsRef<[u64]>>(
    cursor: JsonCursor<'_, W>,
    depth: usize,
    limit: usize,
) -> bool {
    if !cursor.is_container() {
        return false;
    }
    if depth >= limit {
        return true;
    }
    let mut child = cursor.first_child();
    while let Some(c) = child {
        if json_nested_past_depth_limit(c, depth + 1, limit) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}

/// [`parse_input`], preceded by [`json_nested_past_depth_limit`]'s depth
/// check (at `M2_PARSE_TIME_DEPTH_LIMIT`) for JSON-sourced input -- see
/// that function's own doc comment for why. Used by `--slurp`'s and
/// `--inplace`'s own DOM-fallback call sites only -- `--eval-all` calls
/// plain [`parse_input`] directly (#2282: no M2-parity pre-check applies
/// to it).
///
/// The JSON arm builds its `JsonIndex` once and hands the root cursor on to
/// [`parse_json_input_from_cursor`] after the depth check, rather than
/// delegating to [`parse_input`] and building a second index of the same
/// bytes (#2296). The check still runs before any materialization, so the
/// message and exit code are unchanged.
fn parse_input_m2_parity(
    bytes: &[u8],
    format: InputFormat,
    after_bom: bool,
) -> Result<Vec<OwnedValue>> {
    if format == InputFormat::Json {
        return parse_json_values(bytes, |value| {
            let index = JsonIndex::build(value);
            let cursor = index.root(value);
            if json_nested_past_depth_limit(cursor, 0, M2_PARSE_TIME_DEPTH_LIMIT) {
                anyhow::bail!(nesting_depth_exceeded_message(M2_PARSE_TIME_DEPTH_LIMIT));
            }
            parse_json_input_from_cursor(&cursor)
        });
    }
    parse_input(bytes, format, after_bom)
}

/// Reads every top-level value of a `-p json` input through `parse_value`, which reads one
/// (#2839): a stream of several values is several documents, and anything after a value that is
/// not itself a value is an error, where the single-value parse used to read the first value and
/// drop the rest. Fails before returning any value, as yq's `--eval-all` and `--inplace` do.
///
/// An input of at most one value goes to `parse_value` whole, so its errors are unchanged.
fn parse_json_values(
    bytes: &[u8],
    parse_value: impl Fn(&[u8]) -> Result<Vec<OwnedValue>>,
) -> Result<Vec<OwnedValue>> {
    let split = split_json_values(bytes);
    if let (Some(at), false) = (split.stopped_at, split.pieces.is_empty()) {
        anyhow::bail!("YAML parse error: unexpected content at byte offset {at}");
    }
    if split.pieces.len() < 2 {
        return parse_value(bytes);
    }
    let mut values = Vec::with_capacity(split.pieces.len());
    for &(start, end) in &split.pieces {
        values.extend(parse_value(&bytes[start..end])?);
    }
    Ok(values)
}

/// Materialize a JSON document from its already-built root cursor -- the one
/// definition of what [`parse_input`]'s JSON arm does after indexing, shared
/// with [`parse_input_m2_parity`] so the two cannot drift (#2296).
fn parse_json_input_from_cursor<W: AsRef<[u64]> + Clone>(
    cursor: &JsonCursor<'_, W>,
) -> Result<Vec<OwnedValue>> {
    // #2781: pass the root cursor through rather than going via the
    // cursor-less `to_owned_canonicalizing_numbers` wrapper -- the
    // premise that "there is no cursor for the true top-level
    // container" was false at this call site all along; the root
    // cursor is already in hand here, it just was not threaded down.
    // Without it, `tail_gap_ok` falls back to `child_tail_gap_ok`,
    // which can only see a last child and so misses a stray `,` in
    // an empty top-level container (`[,]`/`{,}`) -- every *nested*
    // level already gets `Some(cursor)` (#2403) and closes the same
    // gap via `container_tail_gap_ok`.
    let value = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), cursor, 0)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(vec![value])
}

/// Parse input bytes according to the specified format.
fn parse_input(bytes: &[u8], format: InputFormat, after_bom: bool) -> Result<Vec<OwnedValue>> {
    match format {
        // A string format's bytes are the JSON string they decoded to (#6925); a props file's are
        // YAML by now, and are not read here.
        InputFormat::Json | InputFormat::Base64 | InputFormat::Uri => {
            parse_json_values(bytes, |value| {
                let index = JsonIndex::build(value);
                parse_json_input_from_cursor(&index.root(value))
            })
        }
        InputFormat::Yaml
        | InputFormat::Auto
        | InputFormat::Props
        | InputFormat::Csv
        | InputFormat::Tsv
        | InputFormat::Ini
        | InputFormat::Xml
        | InputFormat::Toml
        | InputFormat::Kyaml => {
            // Parse as YAML (Auto defaults to YAML when no extension hint)
            let mut index = build_yq_source(bytes, after_bom)
                .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
            index.render_merges_through_aliases_only(); // #4987, see the stdin site
            note_synthesized_empty(&mut index); // #5008
            let root = index.root(bytes);

            match root.value() {
                YamlValue::Sequence(docs) => {
                    let mut values = Vec::new();
                    let mut rest = docs;
                    while let Some((doc_cursor, next)) = rest.uncons_cursor() {
                        values.push(yaml_to_owned_value(doc_cursor)?);
                        rest = next;
                    }
                    Ok(values)
                }
                // Documents are always wrapped in a virtual root sequence, so
                // this is defensive; `root` itself is this single document's
                // cursor either way.
                _ => Ok(vec![yaml_to_owned_value(root)?]),
            }
        }
    }
}

/// A single jq result value paired with its parallel [`CommentTree`] (issue #710).
type ResultWithComments = (OwnedValue, CommentTree);

/// Flags for [`evaluate_yaml_direct_filtered`], grouped into one struct
/// rather than four bool parameters (clippy's `fn_params_excessive_bools`/
/// `too_many_arguments`, #1398).
struct DirectEvalOptions {
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
    /// Route JSON input through `YamlIndex::mark_json_sourced` instead of
    /// evaluating genuine YAML source — see the function's own doc comment.
    mark_json_sourced: bool,
    /// Stop evaluating further documents at the first error the program raises, as real yq
    /// does (#2810). Off for the callers that keep going: `--split-exp` and `--inplace`.
    stop_at_error: bool,
    /// The source lost a leading byte-order mark, so yq read it with no header (#6762).
    after_bom: bool,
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
fn evaluate_yaml_direct_filtered(
    source: &[u8],
    expr: &Expr,
    doc_filter: Option<(usize, usize)>,
    sink: &mut ErrorSink,
    opts: DirectEvalOptions,
) -> Result<(Vec<Vec<ResultWithComments>>, usize)> {
    let DirectEvalOptions {
        need_comments,
        strip_style,
        sort_keys,
        mark_json_sourced,
        stop_at_error,
        after_bom,
    } = opts;
    // #2279: build_json_sourced parses with JSON's flow-sequence delimiter
    // rules *and* marks the index; the two cannot be applied separately,
    // since `[1,]` is already accepted by the time a post-build mark runs.
    // #2839: several top-level values are several documents; the index then addresses the
    // rewritten stream, which is only built once the single-value parse has failed.
    let mut streamed: Option<Vec<u8>> = None;
    let mut index = if mark_json_sourced {
        let (index, stream) = build_json_sourced_streaming(source)
            .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
        streamed = stream;
        index
    } else {
        build_yq_source(source, after_bom).map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?
    };
    index.render_merges_through_aliases_only(); // #4987, see the stdin site
    note_synthesized_empty(&mut index); // #5008
    let bytes: &[u8] = streamed.as_deref().unwrap_or(source);
    let root = index.root(bytes);

    // YAML documents are wrapped in a sequence at the root
    match root.value() {
        YamlValue::Sequence(mut docs) => {
            let mut doc_results = Vec::new();
            let mut local_idx = 0;
            let errors_before = sink.program_error_count();
            while let Some((cursor, rest)) = docs.uncons_cursor() {
                // Check if this document should be evaluated
                let should_eval = match doc_filter {
                    Some((target_doc, global_offset)) => global_offset + local_idx == target_doc,
                    None => true,
                };

                if should_eval {
                    let results = evaluate_yaml_cursor(
                        cursor,
                        expr,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                    )?;
                    // Only include documents that have results (select may filter them out)
                    if !results.is_empty() {
                        doc_results.push(results);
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
            Ok((doc_results, local_idx))
        }
        _ => {
            // Defensive fallback only, same as the inplace fast path's
            // identical `_ =>` arm below: `root.value()` always reports the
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
                    Ok((vec![results], 1))
                } else {
                    // Empty document
                    Ok((vec![vec![]], 1))
                }
            } else {
                Ok((vec![], 1))
            }
        }
    }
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
struct FallbackStreamState<'a> {
    strip_style: bool,
    /// `--sort-keys`: always on for the alias fallback, the real flag for the mapping-sort one.
    sort_keys: bool,
    doc_streamed: &'a mut bool,
    any_truthy: &'a mut bool,
    /// The source lost a leading byte-order mark (#6762).
    after_bom: bool,
}

/// Whether a YAML output takes the DOM route for the whole input instead of the M2 streamers:
/// `--sort-keys` over aliases (#1350, #2486), whose sort can invert an anchor and its alias, and a
/// sort of a mapping, which the streamers write without its entries' presentation (#4386). The
/// one definition both the stdin and the per-file site read.
///
/// An array of the document's own nodes (#3475, [`is_array_of_nodes`]) streams from their cursors, so
/// a YAML document with an alias takes the DOM route instead: the streamers write an `*alias` whose
/// `&anchor` the array does not hold, which the DOM route's soundness pass expands (CLAUDE.md:
/// succinctly never emits YAML it cannot read back). The comments between a sequence's items, and a
/// document's own foot comment, are the streamers' own since #6736 and #3475.
fn needs_dom_fallback(
    sort_keys: bool,
    output_format: OutputFormat,
    index: &YamlIndex,
    expr: &Expr,
    bytes: &[u8],
) -> bool {
    output_format == OutputFormat::Yaml
        && ((sort_keys && index.has_aliases())
            || sorts_a_mapping(expr, index, bytes)
            || reorders_a_flow_sequence(expr, index, bytes)
            || maps_a_commented_flow_collection(expr, index, bytes)
            || (is_array_of_nodes(expr) && index.has_aliases()))
}

/// Whether `expr` is itself a `sort`, `sort_by`, `reverse`, `unique` or `unique_by`: on a
/// document's own sequence these reorder it in place in yq, so its head comment stays on top
/// (#4926).
fn reorders_a_sequence(expr: &Expr) -> bool {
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
fn split_reorder_read(expr: &Expr) -> Option<(Option<Expr>, &Expr)> {
    split_static_nav_then(expr, reorders_a_sequence)
}

/// `expr` as `NAV | map(f)` for a static navigation `NAV` (none for the document itself): the
/// navigation (`None` at the root) and the `map`; `None` for any other shape (#6986).
///
/// A `map` whose body the parser answers over the list of members is parsed as
/// `(if has-members then [.[] | f] else . end) | map(.)` ([`jq::is_yq_map_over_the_list`]); that
/// `if` stage is the `map`'s own, not part of `NAV`, so its result takes the mapped node's style as
/// a plain `map`'s does (#8100).
fn split_map_read(expr: &Expr) -> Option<(Option<Expr>, &Expr)> {
    let (mut nav, last) = split_last_stage(expr)?;
    if !matches!(last, Expr::Builtin(Builtin::Map(_))) {
        return None;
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
fn split_static_nav_then(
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
fn flow_collection_target<'a, W: AsRef<[u64]> + Clone>(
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
fn reorder_read_as_write<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    let (nav, reorder) = split_reorder_read(expr)?;
    flow_sequence_target(nav.as_ref(), cursor)?;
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

/// Give the one array `results` holds the flow style of the node a `NAV | map(f)` maps, when that
/// node is a flow-style sequence or mapping, and nothing else of that node: yq's `map` builds a
/// new sequence that copies the style of the node it maps, not its comments or anchor (#6986).
/// The items keep the trees the evaluation gave them.
fn restyle_flow_map_result<W: AsRef<[u64]> + Clone>(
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
    if flow_collection_target(nav.as_ref(), cursor).is_some() {
        tree.set_meta(NodeMeta::empty().with_style("flow"));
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

fn stream_yaml_sort_keys_alias_fallback<W: Write>(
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
            *any_truthy |= !matches!(&result, OwnedValue::Null | OwnedValue::Bool(false));
            let separator = first_result_in_doc.then_some(DocSeparatorArgs {
                doc_streamed: &mut *doc_streamed,
                no_doc: output_config.no_doc,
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
/// This is `yq_runner.rs`'s own function (`jq_runner.rs` has an unrelated,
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
fn evaluate_input(
    input: &OwnedValue,
    expr: &jq::Expr,
    sink: &mut ErrorSink,
) -> Result<Vec<OwnedValue>> {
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
fn query_result_to_owned_values(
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

// `is_alias_sensitive_assign` (and its `contains_assign` half) moved into the
// library (`jq::is_alias_sensitive_assign`, #1351) so the alias-identity
// redirect's `|=` terminal rule and this file's alias-sync/presentation gates
// read one definition.

/// Walk `cursor`'s document collecting, for every anchor with at least one
/// alias, its definition path and the path of every alias that resolves to
/// it (#711). Paths are plain `String`/`i64` key sequences -- the same shape
/// `sync_aliased_paths` (and jq's own `getpath`/`setpath`) use -- so they
/// line up with coordinates in the `OwnedValue` tree `to_owned` builds from
/// this same document.
///
/// Mirrors `yaml_to_owned_value`'s recursion, including its treatment of
/// merge keys (`<<: *base`): `Mapping`'s `fields` iterator already resolves
/// them transparently, so this walk does too, unchanged. Fixing merge-key/
/// anchor interaction is issue #712's territory, not this one.
fn collect_alias_groups<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> {
    let mut defs: IndexMap<String, Vec<OwnedValue>> = IndexMap::new();
    let mut aliases: IndexMap<String, Vec<Vec<OwnedValue>>> = IndexMap::new();
    let mut path = Vec::new();
    walk_alias_groups(cursor, &mut path, &mut defs, &mut aliases);
    defs.into_iter()
        .filter_map(|(name, def_path)| Some((def_path, aliases.swap_remove(&name)?)))
        .collect()
}

fn walk_alias_groups<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    path: &mut Vec<OwnedValue>,
    defs: &mut IndexMap<String, Vec<OwnedValue>>,
    aliases: &mut IndexMap<String, Vec<Vec<OwnedValue>>>,
) {
    // `anchor()` returns `None` for alias nodes, so an alias is never
    // mistaken for its own definition here.
    if let Some(name) = cursor.anchor() {
        defs.insert(name.to_string(), path.clone());
    }
    match cursor.value() {
        YamlValue::Mapping(fields) => {
            for field in fields {
                path.push(OwnedValue::String(
                    field.key().key_string().into_owned().into(),
                ));
                walk_alias_groups(field.value_cursor(), path, defs, aliases);
                path.pop();
            }
        }
        YamlValue::Sequence(elements) => {
            let mut idx = 0i64;
            let mut rest = elements;
            // `uncons_resolved_cursor`, not `uncons_cursor`: a bare `-`
            // item's own anchor (if any) sits on the deferred value's line,
            // not the wrapper's, and this function's own `cursor.anchor()`
            // check above doesn't resolve through the wrapper itself (see
            // `YamlCursor::anchor`'s doc comment) — an unresolved cursor
            // here would silently miss the anchor and break alias-sync
            // bookkeeping for a bare-dash-deferred anchored value (#835).
            while let Some((elem_cursor, next_rest)) = rest.uncons_resolved_cursor() {
                path.push(OwnedValue::Int(idx));
                walk_alias_groups(elem_cursor, path, defs, aliases);
                path.pop();
                idx += 1;
                rest = next_rest;
            }
        }
        YamlValue::Alias { anchor_name, .. } => {
            aliases
                .entry(anchor_name.to_string())
                .or_default()
                .push(path.clone());
        }
        _ => {}
    }
}

/// One step of a *statically resolvable* write path (#870).
///
/// A negative index is kept exactly as written: `-1` only means anything
/// relative to the container it lands in, so
/// [`reconcile_presentation_at_depth`] resolves it once it has that
/// container in hand.
#[derive(Clone, Debug, PartialEq)]
enum PathStep {
    Key(String),
    Index(i64),
    /// Every member of the node at the path (`.[]`): a write of a closed literal through it
    /// (`.[] |= [1]`) reaches each child, whichever key or slot it holds (#7236). Only
    /// [`collect_write_targets`] makes one, for `=` and `|=` with a closed literal, alone or beside
    /// other writes of the pipe.
    Each,
    /// A spelled integer key (`.m[0x1]`, `.s[01]`, #7999) as the AST names it: the key of that
    /// text in a mapping, the slot of that value anywhere else. [`collect_write_targets`]
    /// resolves it against the document into a [`PathStep::Key`] or [`PathStep::Index`] before
    /// anything else reads the path, and `chained_write_stages` into the index.
    Spelled(i64, String),
}

/// What a write did at the path it resolved to (#870).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteKind {
    /// `=`, `|=`, a compound assign or `//=`: the node **at** the path was
    /// rewritten in place.
    Set,
    /// `del(...)`: the node at the path was removed from its parent, so the
    /// parent's later children all shifted down one slot.
    Del,
}

/// A path a write actually touched, plus what it did there (#870).
#[derive(Clone, Debug)]
struct WriteTarget {
    path: Vec<PathStep>,
    kind: WriteKind,
    /// The written value is a closed literal — it reads nothing from the
    /// document, so every node it produces is freshly constructed and can
    /// have inherited no presentation from anything. See
    /// [`is_closed_literal`].
    fresh: bool,
    /// The written value is another node of the document (`= .j`, `= $x`), not a closed literal:
    /// in yq it brings that node's own presentation along (#4113).
    copies: bool,
    /// Which write of the pipe this is, in execution order (#2512). The paths of one
    /// `del(.arr[0], .arr[2])` share a stage and name slots of the same array; a later stage's
    /// static index is read after every earlier `del` has renumbered it.
    stage: usize,
    /// The write appends one string literal to the sequence at the path (`+= "z"`, `|= . + "z"`,
    /// `= PATH + "z"`, #7070): yq copies the quote style of the sequence's first element onto it.
    appends: bool,
}

/// Collect the [`PathStep`]s of a *static* navigation chain, returning
/// `false` for anything whose resolved path is not a single, document-
/// independent sequence known from the AST alone.
///
/// Accepts exactly `Identity`/`Field`/`Index` chained through `Pipe`, plus
/// the `Paren`/`Optional` wrappers [`is_alias_sensitive_assign`] already
/// unwraps. Everything else — `Iterate` (`.[]`), a computed key
/// (`IndexExpr`), a slice, a `Comma`, a function call — is rejected, and
/// its caller falls back to the pre-#870 lockstep walk.
///
/// Constant keys never need special handling here: the parser folds
/// `.["a"]` into [`Expr::Field`] and `.[0]` into [`Expr::Index`] (see
/// [`Expr::IndexExpr`]'s own doc comment), so a static chain is always
/// spelled with those two variants. [`Expr::Index`]'s `key` slot only
/// carries a *spelling* for `path()` output; `idx` is what navigation —
/// and therefore reconciliation — actually uses.
/// The elements of an array literal's body: the parser stores `[a, b]` as
/// `Array(Comma([a, b]))` and a one-element `[a]` as `Array(a)`.
fn array_literal_items(inner: &Expr) -> Vec<&Expr> {
    match inner {
        Expr::Comma(items) => items.iter().collect(),
        single => vec![single],
    }
}

/// [`static_path_steps`] for a path spelled as an array literal of string
/// and integer literals (`["arr", 0]`), the form `setpath`/`delpaths` take.
fn literal_path_steps(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    let Expr::Array(inner) = expr else {
        return false;
    };
    array_literal_items(inner).iter().all(|item| match item {
        Expr::Literal(Literal::String(key)) => {
            out.push(PathStep::Key(key.to_string()));
            true
        }
        Expr::Literal(Literal::Int(idx)) => {
            out.push(PathStep::Index(*idx));
            true
        }
        // The parser keeps an integer literal's spelling (`NumberLiteral`,
        // #1008); only a plain integer spelling names an index.
        Expr::Literal(Literal::NumberLiteral(_, text)) => match text.parse::<i64>() {
            Ok(idx) => {
                out.push(PathStep::Index(idx));
                true
            }
            Err(_) => false,
        },
        _ => false,
    })
}

fn static_path_steps(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    static_path_steps_each(expr, false, out)
}

/// [`static_path_steps`], reading `.[]` as a [`PathStep::Each`] when `each` is set (#7236).
fn static_path_steps_each(expr: &Expr, each: bool, out: &mut Vec<PathStep>) -> bool {
    match expr {
        Expr::Identity => true,
        Expr::Iterate if each => {
            out.push(PathStep::Each);
            true
        }
        Expr::Field(name) => {
            out.push(PathStep::Key(name.clone()));
            true
        }
        Expr::Index { idx, .. } => {
            out.push(PathStep::Index(*idx));
            true
        }
        // #2126: `del(.["a"][0])` keeps the bracket form; it is `del(.a[0])` to the reconcile.
        // #7999: a spelled integer key is a field or an index, which the document decides.
        Expr::IndexExpr { target, .. } => {
            let step = match (expr.literal_bracket_key(), expr.spelled_int_bracket()) {
                (Some((_, name)), _) => PathStep::Key(name.into()),
                (None, Some((_, idx, text))) => PathStep::Spelled(idx, text.into()),
                (None, None) => return false,
            };
            static_path_steps_each(target, each, out) && {
                out.push(step);
                true
            }
        }
        // #3551: bare `first` is yq's path step to a sequence's element 0
        // (`del(first)` on `[1,2]` is `[2]`), so a delete through it shifts
        // the same positions `del(.[0])` does. Without this arm the
        // reconcile gave up on the write and fell back to positional
        // lockstep, which put `# one` on what had been the second item and
        // swapped anchors. A mapping never reaches a write through `first`
        // (the evaluator refuses it), and on an empty sequence, a scalar or
        // `null` it names no path, so the document -- and the reconcile --
        // is untouched either way.
        Expr::Builtin(Builtin::First) => {
            out.push(PathStep::Index(0));
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => static_path_steps_each(inner, each, out),
        Expr::Pipe(stages) => stages.iter().all(|s| static_path_steps_each(s, each, out)),
        _ => false,
    }
}

/// `expr` without its enclosing parentheses.
fn strip_parens(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(inner) => strip_parens(inner),
        other => other,
    }
}

/// Whether `expr` is a string literal written in the filter (`"z"`), parentheses aside (#7070).
fn is_string_literal(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Literal(Literal::String(_)))
}

/// Whether `expr` produces a value that reads nothing from the document, so
/// every node in it is freshly constructed (#870).
///
/// Real yq carries presentation on node identity: `.o = {"a": "1"}` drops
/// `a`'s old comment because the `"1"` in the filter is a *new* scalar node,
/// while `.o = {"a": .o.a}` keeps it because that one is the original node
/// arriving by a different route (both verified against yq v4.53.3).
/// Provable closedness is the half of that distinction reachable without a
/// shared-node value model (#1351 closed the alias half of that model with a
/// path redirect, not a shared node, so this half still stands alone).
///
/// Deliberately one-directional: `true` means "certainly constructed", and
/// anything not on this list answers `false` even when it happens to be
/// closed. A false `true` would *discard* presentation the document really
/// owns, so the burden of proof sits on the destructive answer.
fn is_closed_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) => true,
        Expr::Array(inner) | Expr::Paren(inner) | Expr::Negate(inner) => is_closed_literal(inner),
        Expr::Comma(parts) => parts.iter().all(is_closed_literal),
        // `[1] | .` reads nothing either: the stages after the first only pass it on (#7236). `debug`
        // is one of them, as in `is_value_identity_stage`.
        Expr::Pipe(stages) => match stages.split_first() {
            Some((first, rest)) => {
                is_closed_literal(first)
                    && rest
                        .iter()
                        .all(|s| is_value_identity_stage(strip_parens(s)))
            }
            None => false,
        },
        Expr::Arithmetic { left, right, .. } => is_closed_literal(left) && is_closed_literal(right),
        Expr::Object(entries) => entries.iter().all(|e| {
            let key_closed = match &e.key {
                ObjectKey::Literal(_) => true,
                ObjectKey::Bare => false,
                ObjectKey::Expr(k) => is_closed_literal(k),
            };
            key_closed && is_closed_literal(&e.value)
        }),
        _ => false,
    }
}

/// Resolve which paths `expr` writes to, or `None` when any write stage's
/// left-hand side is not a static navigation chain (#870).
///
/// `None` is not an error — it means "reconcile the way it did before
/// #870", which is still correct for every write that doesn't reshuffle
/// positions, and no worse than before for one that does.
///
/// Only expressions [`is_alias_sensitive_assign`] already accepts reach
/// here, so the pass-through arms below mirror its own allow-list exactly:
/// `.`, `select(...)`, `empty`, `debug`/`debug(msg)` rewrite nothing and
/// therefore contribute no target.
///
/// Resolving each stage's left-hand side independently — rather than
/// re-evaluating the pipe against a running document, as an earlier plan
/// for this issue proposed — is exact precisely *because* every accepted
/// path is static: `.arr[0]` denotes `["arr", 0]` whatever the document
/// holds, so no stage's resolution can depend on an earlier stage's write.
/// A path that *would* depend on the document (`.arr[(.i)] = 1`) is
/// rejected by [`static_path_steps`] instead of being resolved against a
/// document that may already be stale.
fn collect_write_targets(expr: &Expr, doc: Option<&OwnedValue>) -> Option<Vec<WriteTarget>> {
    /// The stage of the next write: one past the last target pushed (a comma `del` pushes
    /// several targets under one stage).
    fn next_stage(out: &[WriteTarget]) -> usize {
        out.last().map_or(0, |t| t.stage + 1)
    }

    fn push(lhs: &Expr, kind: WriteKind, flags: (bool, bool), out: &mut Vec<WriteTarget>) -> bool {
        push_appending(lhs, kind, flags, false, out)
    }

    /// [`push`] for a write that may append one string literal to the sequence at `lhs`.
    fn push_appending(
        lhs: &Expr,
        kind: WriteKind,
        flags: (bool, bool),
        appends: bool,
        out: &mut Vec<WriteTarget>,
    ) -> bool {
        let stage = next_stage(out);
        push_at(lhs, kind, flags, appends, stage, out)
    }

    fn push_at(
        lhs: &Expr,
        kind: WriteKind,
        (fresh, copies): (bool, bool),
        appends: bool,
        stage: usize,
        out: &mut Vec<WriteTarget>,
    ) -> bool {
        match lhs {
            Expr::Paren(inner) => push_at(inner, kind, (fresh, copies), appends, stage, out),
            // `del(.arr[0], .arr[2])` removes both, and each branch is a
            // path of its own — a generator is only valid on a `del`'s
            // left, never an assignment's, so this arm is gated on `Del`
            // rather than accepting `.a, .b = 1`. The one assignment it takes is an append
            // (`(.a, .b) += "z"`, `(.a, .b) |= . + "z"`, #7070), which writes each branch's own
            // sequence the same way.
            Expr::Comma(branches) if kind == WriteKind::Del || appends => branches
                .iter()
                .all(|b| push_at(b, kind, (fresh, copies), appends, stage, out)),
            _ => {
                let mut path = Vec::new();
                // #7236: a write of a closed literal reaches every member `.[]` yields, and each
                // gets the node a literal builds. Nothing else is read through `.[]` here.
                let each = kind == WriteKind::Set && fresh;
                if !static_path_steps_each(lhs, each, &mut path) {
                    return false;
                }
                out.push(WriteTarget {
                    path,
                    kind,
                    fresh,
                    copies,
                    stage,
                    appends,
                });
                true
            }
        }
    }

    fn walk<'e>(expr: &'e Expr, scope: &mut DefScope<'e>, out: &mut Vec<WriteTarget>) -> bool {
        match expr {
            // Only `=` and `|=` can be proved to write a constructed value, and only with a
            // closed-literal right side: a compound assign's operator reads the node already
            // there, so its result is never wholly fresh. `|=` with a closed literal reads
            // nothing from the node (#4113), and yq treats `.a |= {"k": 3}` and
            // `.a = {"k": 3}` alike (verified against v4.53.3 for object, array and scalar
            // literals). `fresh` does not change how a kind change treats an alias mark, which
            // looks only at whether the position is a write target. An `=` whose right side is
            // not closed is a `copies` write: the node it copies brings its presentation.
            Expr::Assign { path, value } => {
                let closed = is_closed_literal(value);
                // `.a = .a + "z"`: the right side reads the same path and adds a string literal.
                let appends = matches!(
                    strip_parens(value),
                    Expr::Arithmetic { op: ArithOp::Add, left, right, .. }
                        if strip_parens(left) == strip_parens(path) && is_string_literal(right)
                );
                push_appending(path, WriteKind::Set, (closed, !closed), appends, out)
            }
            Expr::Update { path, filter } => {
                // `.a |= . + "z"`.
                let appends = matches!(
                    strip_parens(filter),
                    Expr::Arithmetic { op: ArithOp::Add, left, right, .. }
                        if matches!(strip_parens(left), Expr::Identity) && is_string_literal(right)
                );
                push_appending(
                    path,
                    WriteKind::Set,
                    (is_closed_literal(filter), false),
                    appends,
                    out,
                )
            }
            Expr::CompoundAssign { path, op, value } => {
                // `.a += "z"`.
                let appends = matches!(op, AssignOp::Add) && is_string_literal(value);
                push_appending(path, WriteKind::Set, (false, false), appends, out)
            }
            Expr::AlternativeAssign { path, .. } => push(path, WriteKind::Set, (false, false), out),
            Expr::Builtin(Builtin::Del(inner)) => push(inner, WriteKind::Del, (false, false), out),
            // #2855: `sort_keys(f)` is a write (reorders `f`'s own mapping
            // entries in place) exactly like `|=`'s -- same `WriteKind::Set`,
            // never fresh, since it only reorders what's already there. A
            // bare `sort_keys`/`sort_keys()` (no path at all) never reaches
            // a write; it always raises at evaluation, so it's treated the
            // same as `Expr::Identity` above -- no target, but not a reason
            // to give up on the whole expression's write analysis either.
            Expr::Builtin(Builtin::SortKeys(Some(path))) => {
                push(path, WriteKind::Set, (false, false), out)
            }
            Expr::Builtin(Builtin::SortKeys(None)) => true,
            // `setpath(["a", 0]; v)` / `delpaths([["a", 0]])` name their
            // paths as array literals (#1351 made both alias-sensitive, so
            // they reach this walk). Only a literal path list is static; a
            // computed one gives up the whole expression, as a computed
            // `.[(.i)]` does above.
            Expr::Builtin(Builtin::SetPath(path, value)) => {
                let mut steps = Vec::new();
                if !literal_path_steps(path, &mut steps) {
                    return false;
                }
                out.push(WriteTarget {
                    path: steps,
                    kind: WriteKind::Set,
                    fresh: is_closed_literal(value),
                    copies: !is_closed_literal(value),
                    stage: next_stage(out),
                    appends: false,
                });
                true
            }
            // Only a one-path list: yq applies `delpaths` sequentially (a
            // second index resolves against the already-shortened array, so
            // `[["arr",0],["arr",2]]` on three elements deletes one, verified
            // live), which is not the simultaneous set `array_sources` models
            // for `del(.a, .b)`; a longer list gives up as a non-static write.
            Expr::Builtin(Builtin::DelPaths(paths)) => {
                let Expr::Array(inner) = paths.as_ref() else {
                    return false;
                };
                let items = array_literal_items(inner);
                let [single] = items.as_slice() else {
                    return false;
                };
                let mut steps = Vec::new();
                if !literal_path_steps(single, &mut steps) {
                    return false;
                }
                out.push(WriteTarget {
                    path: steps,
                    kind: WriteKind::Del,
                    fresh: false,
                    copies: false,
                    stage: next_stage(out),
                    appends: false,
                });
                true
            }
            Expr::Identity
            | Expr::Builtin(
                Builtin::Select(_) | Builtin::Empty | Builtin::Debug | Builtin::DebugMsg(_),
            ) => true,
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, scope, out),
            Expr::Shared(inner) => walk(inner, scope, out),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, scope, out)),
            // #2091: exactly the wrappers `is_alias_sensitive_assign`
            // follows. When the gate accepted a wrapped write and this walk
            // did not, `write_targets` came back empty and
            // `reconcile_presentation` silently fell back to the positional
            // lockstep -- turning "no comments on a wrapped write" into "the
            // *wrong* comments", which `-i` then writes to disk.
            // `1 as $v | del(.arr[0])` is real yq syntax and printed
            // `- 2 # one` where yq prints `- 2 # two`.
            Expr::As { body, .. } | Expr::AsPattern { body, .. } => walk(body, scope, out),
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let def = jq::VisibleDef {
                    name,
                    arity: params.len(),
                    body,
                    outer: scope.depth(),
                };
                scope.with_def(def, |scope| walk(then, scope, out))
            }
            // `memoize: false` -- unlike the two boolean predicates, this
            // walk's answer is not only its `bool` but the targets it
            // appended, and a cached `true` would skip appending them the
            // second time.
            Expr::FuncCall { name, args, .. } => {
                scope.resolve(name, args.len()).is_some_and(|def| {
                    scope.in_def_body(def, false, |scope| walk(def.body, scope, out))
                })
            }
            Expr::DefCall { def, args, .. } => {
                args.is_empty() && {
                    let bound = jq::bound_def(def, scope.depth());
                    scope.in_def_body(bound, false, |scope| walk(&def.body, scope, out))
                }
            }
            _ => false,
        }
    }

    let mut out = Vec::new();
    if !walk(expr, &mut DefScope::default(), &mut out) {
        return None;
    }
    resolve_spelled_steps(&mut out, doc);
    resolve_stage_order(out)
}

/// Turn every [`PathStep::Spelled`] of `targets` into the step it names in `doc`, the document the
/// first write reads (#7999): the key of its text where the node it indexes is a mapping, the slot
/// of its value anywhere else (a sequence, or a `null` or absent node, which the write makes a
/// sequence, as in yq).
///
/// Where `doc` cannot say which node the step indexes, it is the slot of its value, the integer
/// index the parser folded such a key to before #7999: with no document, after a `.[]` (whose
/// members may differ in kind), or under a node an earlier stage wrote at or above, or renumbered
/// by removing a slot of a sequence above it. That is right on a sequence and, on a mapping, a
/// target the reconcile does not find, as it always was; the write itself names the key.
fn resolve_spelled_steps(targets: &mut [WriteTarget], doc: Option<&OwnedValue>) {
    for i in 0..targets.len() {
        for p in 0..targets[i].path.len() {
            let PathStep::Spelled(idx, text) = &targets[i].path[p] else {
                continue;
            };
            let (idx, text) = (*idx, text.clone());
            let container = &targets[i].path[..p];
            let leads = |steps: &[PathStep]| {
                steps.len() <= container.len()
                    && steps
                        .iter()
                        .zip(container)
                        .all(|(a, b)| a == b || *a == PathStep::Each)
            };
            let stage = targets[i].stage;
            let moved = targets[..i].iter().filter(|u| u.stage < stage).any(|u| {
                leads(&u.path)
                    || (renumbers_array(u)
                        && u.path.len() <= container.len()
                        && leads(&u.path[..u.path.len() - 1]))
            });
            let known = doc.filter(|_| !moved && !container.contains(&PathStep::Each));
            let step = match known.and_then(|doc| read_owned_at(doc, container)) {
                Some(OwnedValue::Object(_)) => PathStep::Key(text),
                _ => PathStep::Index(idx),
            };
            targets[i].path[p] = step;
        }
    }
}

/// Whether `target` removes an array slot, renumbering the ones after it.
fn renumbers_array(target: &WriteTarget) -> bool {
    target.kind == WriteKind::Del && matches!(target.path.last(), Some(PathStep::Index(_)))
}

/// What one stage's `del`s did to a path, from [`shift_through_stage`].
enum Shifted {
    /// The path, in the other side's coordinates.
    Path(Vec<PathStep>),
    /// The node the path names was removed by the stage.
    Removed,
    /// A negative index follows a renumbered array, and what it names depends on a length this
    /// walk does not know.
    Unknown,
}

/// The slots one stage removed from one array: the array's path, and the removed indices
/// ascending.
type StageRemovals = (Vec<PathStep>, Vec<i64>);

/// Carry `path` across one stage of `del`s. Forward, `path` is read before the stage and comes
/// back as it reads after it (or [`Shifted::Removed`] if the stage removed the node); backward,
/// the reverse. Each removal is matched against the path as given, so the stage's removals act
/// together, as `del(.arr[0], .arr[2])` does.
fn shift_through_stage(path: &[PathStep], stage: &[StageRemovals], backward: bool) -> Shifted {
    let mut shifted = path.to_vec();
    for (array, removed) in stage {
        if path.len() <= array.len() || path[..array.len()] != **array {
            continue;
        }
        let PathStep::Index(slot) = &path[array.len()] else {
            continue;
        };
        if *slot < 0 {
            return Shifted::Unknown;
        }
        let moved = if backward {
            removed.iter().fold(
                *slot,
                |slot, gone| if *gone <= slot { slot + 1 } else { slot },
            )
        } else if removed.contains(slot) {
            return Shifted::Removed;
        } else {
            slot - removed.iter().filter(|gone| **gone < *slot).count() as i64
        };
        shifted[array.len()] = PathStep::Index(moved);
    }
    Shifted::Path(shifted)
}

/// Put the targets of a pipe's writes in one coordinate system each can be reconciled in (#870,
/// #2512), or decline with `None`.
///
/// A `del` at an array index renumbers every later slot, so a static index written in one stage
/// names one node before a `del` and another after it: `.arr[1] = ... | del(.arr[0])` and
/// `del(.arr[0]) | .arr[0] = ...` touch the same node, and name it differently. The reconcile
/// reads two kinds of index:
///
/// - the slot a `del` removed, in the *pristine* array ([`array_sources`] remaps against it);
/// - every other step, which is descended into by the slot the node holds in the *result*
///   ([`descend_index`]).
///
/// Each target is carried across the stages that disagree with it: a `del`'s own last index back
/// across the `del`s before it, and every other step forward across the `del`s after it. A node
/// a later stage removes needs no target (it is gone from the result), so its targets are
/// dropped.
///
/// Pipes whose `del`s touch no array another write reaches are returned untouched. Declined
/// (leaving the positional walk): a negative index into a renumbered array, and a stage whose
/// `del`s nest (`del(.a[0], .a[1].b[0])`), where one removal renumbers the array another is
/// written against. A write past the end of the array is resolved but still prints the old way:
/// the array it makes is longer than the survivors [`array_sources`] predicts.
fn resolve_stage_order(out: Vec<WriteTarget>) -> Option<Vec<WriteTarget>> {
    // `d` renumbers `t` when `t` goes through the array `d` removes a slot of. Deletions of the
    // same array in one stage are exempt: `array_sources` removes them as one set, which is what
    // `del(.arr[0], .arr[2])` means.
    let renumbered = |d: &WriteTarget, t: &WriteTarget| {
        let array = &d.path[..d.path.len() - 1];
        t.path.len() > array.len()
            && t.path[..array.len()] == *array
            && !(t.stage == d.stage && t.kind == WriteKind::Del && t.path.len() == array.len() + 1)
    };
    // One pass over the `del`/target pairs: whether any is renumbered at all, whether one stage's
    // removals renumber each other's arrays (they act together, which that breaks), and whether
    // the renumbering `del` has a negative index (which slot it removes depends on a length this
    // walk does not know).
    let (mut related, mut nested, mut negative) = (false, false, false);
    for (di, d) in out.iter().enumerate().filter(|(_, d)| renumbers_array(d)) {
        for (_, t) in out.iter().enumerate().filter(|(ti, _)| *ti != di) {
            if renumbered(d, t) {
                related = true;
                nested |= d.stage == t.stage;
                negative |= matches!(d.path.last(), Some(PathStep::Index(slot)) if *slot < 0);
            }
        }
    }
    if !related {
        return Some(out);
    }
    if nested || negative {
        return None;
    }

    let mut stages: BTreeMap<usize, Vec<StageRemovals>> = BTreeMap::new();
    for d in out.iter().filter(|d| renumbers_array(d)) {
        let Some((PathStep::Index(slot), array)) = d.path.split_last() else {
            continue;
        };
        // Nothing else goes through this array (checked above), so what it removes is moot.
        if *slot < 0 {
            continue;
        }
        let removals = stages.entry(d.stage).or_default();
        match removals.iter_mut().find(|(a, _)| a == array) {
            Some((_, removed)) => removed.push(*slot),
            None => removals.push((array.to_vec(), vec![*slot])),
        }
    }
    for removed in stages.values_mut().flatten().map(|(_, removed)| removed) {
        removed.sort_unstable();
        removed.dedup();
    }

    let mut resolved = Vec::with_capacity(out.len());
    'targets: for target in out {
        let renumbers = renumbers_array(&target);
        // Everything that is descended into reads as the result does: carried forward across the
        // stages after this one. A `del`'s own last index is the exception, and keeps the slot of
        // the array it was removed from.
        let steps = target.path.len() - usize::from(renumbers);
        let mut path = target.path[..steps].to_vec();
        for (_, stage) in stages.range(target.stage + 1..) {
            match shift_through_stage(&path, stage, false) {
                Shifted::Path(shifted) => path = shifted,
                Shifted::Removed => continue 'targets,
                Shifted::Unknown => return None,
            }
        }
        if renumbers {
            let mut pristine = target.path.clone();
            for (_, stage) in stages.range(..target.stage).rev() {
                match shift_through_stage(&pristine, stage, true) {
                    Shifted::Path(shifted) => pristine = shifted,
                    Shifted::Removed | Shifted::Unknown => return None,
                }
            }
            path.extend(pristine.pop());
        }
        resolved.push(WriteTarget { path, ..target });
    }
    Some(resolved)
}

/// A write path, relative to the node currently being reconciled, paired
/// with what the write did there and whether its value was constructed
/// outright (#870).
type RelTarget<'t> = (&'t [PathStep], WriteKind, bool, bool, bool);

/// Turn a jq index (possibly negative) into a slot of a `len`-element
/// container, matching `numeric_key_to_index`'s from-the-end convention.
fn resolve_index(idx: i64, len: usize) -> Option<usize> {
    let resolved = if idx < 0 {
        len.checked_sub(idx.unsigned_abs() as usize)?
    } else {
        idx as usize
    };
    (resolved < len).then_some(resolved)
}

/// Whether a `del()` in this filter removed object key `key` of the node being reconciled
/// (#4113): a key that is also in the result was written again afterwards.
fn key_deleted_here(targets: &[RelTarget<'_>], key: &str) -> bool {
    targets.iter().any(|(steps, kind, ..)| {
        *kind == WriteKind::Del && matches!(steps, [PathStep::Key(k)] if k == key)
    })
}

/// Whether one of `targets` (already narrowed to a child) writes a closed literal at the child
/// itself.
fn has_fresh_set_here(targets: &[RelTarget<'_>]) -> bool {
    targets
        .iter()
        .any(|(steps, kind, fresh, ..)| steps.is_empty() && *kind == WriteKind::Set && *fresh)
}

/// Whether one of `targets` (already narrowed to a child) writes another node of the document at
/// the child itself (`= .j`, `= $x`), which brings that node's presentation along in yq (#4113).
fn has_copy_here(targets: &[RelTarget<'_>]) -> bool {
    targets
        .iter()
        .any(|(steps, kind, _, copies, _)| steps.is_empty() && *kind == WriteKind::Set && *copies)
}

/// Narrow `targets` to those descending through object key `key`, dropping
/// that step (#870).
fn descend_key<'t>(targets: &[RelTarget<'t>], key: &str) -> Vec<RelTarget<'t>> {
    targets
        .iter()
        .filter_map(
            |(steps, kind, fresh, copies, appends)| match steps.split_first() {
                Some((PathStep::Key(k), rest)) if k == key => {
                    Some((rest, *kind, *fresh, *copies, *appends))
                }
                Some((PathStep::Each, rest)) => Some((rest, *kind, *fresh, *copies, *appends)),
                _ => None,
            },
        )
        .collect()
}

/// Narrow `targets` to those descending through array slot `index` of a
/// `len`-element array, dropping that step (#870).
fn descend_index<'t>(targets: &[RelTarget<'t>], index: usize, len: usize) -> Vec<RelTarget<'t>> {
    targets
        .iter()
        .filter_map(
            |(steps, kind, fresh, copies, appends)| match steps.split_first() {
                Some((PathStep::Index(n), rest)) if resolve_index(*n, len) == Some(index) => {
                    Some((rest, *kind, *fresh, *copies, *appends))
                }
                Some((PathStep::Each, rest)) => Some((rest, *kind, *fresh, *copies, *appends)),
                _ => None,
            },
        )
        .collect()
}

/// Decide which pristine slot each result slot of an array actually came
/// from (#870), given the writes that landed on this array.
///
/// `None` at a slot means "no pristine counterpart" — the slot gets fresh,
/// empty metadata, which is what real `yq` gives a node the write created.
///
/// Positional identity (`i -> i`) is the pre-#870 behaviour and stays the
/// answer for every write that doesn't move anything: `.arr[0] = "z"`
/// rewrites one slot in place, and real `yq` keeps that slot's own style
/// (`- "z"`, verified against the pinned binary).
fn array_sources(
    p_items: &[OwnedValue],
    r_items: &[OwnedValue],
    targets: &[RelTarget<'_>],
) -> Vec<Option<usize>> {
    let wholesale = targets
        .iter()
        .find(|(steps, kind, ..)| steps.is_empty() && *kind == WriteKind::Set);

    if let Some((_, _, fresh, ..)) = wholesale {
        // A closed literal built every element here, so none of them can
        // have inherited anything: `.arr = ["p","q"]` prints two bare
        // scalars in real yq even where the old slots were quoted and
        // commented.
        if *fresh {
            return vec![None; r_items.len()];
        }

        // Otherwise the expression read the document, so some of these
        // elements may be nodes that were already here, arriving at a new
        // slot: a prepend shifts everything down one, a reverse turns the
        // order around. Match each result element to a pristine element
        // holding an equal value.
        let aligned = align_by_value(p_items, r_items);

        // Only *use* that alignment where it is actually evidence of
        // movement, because equal values are circumstantial: `.arr |= [.[]
        // + 1]` turns `[1, 2]` into `[2, 3]`, which reads as "the 2 moved
        // down a slot and the 3 is new" and is really "each element was
        // incremented where it stood". Real yq keeps each node's own
        // comment there, exactly as the positional walk always did, and
        // reading the coincidence as movement would take that away — a step
        // backwards, not the gap this issue is about.
        //
        // Two things make it real rather than circumstantial:
        //
        // 1. something has to have moved at all (`p != i` somewhere), which
        //    rules out a self-assign and an append; and
        // 2. at equal lengths, every element has to be accounted for. A
        //    genuine permutation — a reverse, a sort, a rotation — is a
        //    bijection; a coincidental overlap leaves some result element
        //    unmatched, as `[1, 2] -> [2, 3]` leaves the 3.
        //
        // A length change is movement on its own: inserting or removing an
        // element shifts its neighbours whatever the values say.
        let moved = aligned
            .iter()
            .enumerate()
            .any(|(i, src)| src.is_some_and(|p| p != i));
        let accounted = p_items.len() != r_items.len() || aligned.iter().all(Option::is_some);
        if moved && accounted {
            return aligned;
        }
    }

    // `del(.arr[k])` shifts every later element down one slot, so slot `i`
    // of the result is a *different* pristine node than slot `i` was — the
    // exact case that made `del(.arr[0])` inherit index 0's comment instead
    // of index 1's. The removed set is known exactly, so the remap is too.
    let mut removed: Vec<usize> = targets
        .iter()
        .filter_map(|(steps, kind, ..)| match (steps, kind) {
            ([PathStep::Index(n)], WriteKind::Del) => resolve_index(*n, p_items.len()),
            _ => None,
        })
        .collect();
    if !removed.is_empty() {
        removed.sort_unstable();
        removed.dedup();
        let survivors: Vec<usize> = (0..p_items.len())
            .filter(|i| !removed.contains(i))
            .collect();
        // Only trust the remap when the array that actually came out is the
        // shape it predicts. A pipe that deleted *and* appended, or a `del`
        // whose path didn't resolve the way it reads, falls through to
        // positional rather than misattributing against a model that has
        // already been shown wrong.
        if survivors.len() == r_items.len() {
            return survivors.into_iter().map(Some).collect();
        }
    }

    (0..r_items.len()).map(Some).collect()
}

/// Pair each element of `r_items` with a distinct element of `p_items`
/// holding an equal value, in order (#870).
///
/// Indexes the pristine elements by [`owned_value_align_hash`] first, so a
/// long sequence costs one pass rather than a scan per element — a 100k
/// `.arr |= reverse` was quadratic when this matched by rescanning.
///
/// Ties are broken by document order, which is right for an insertion or a
/// deletion but arbitrary for a permutation of *equal* elements: reversing
/// `[a # c0, a # c1]` pairs `c0` with the first `a` where real yq, which
/// tracks node identity, pairs `c1`. Values alone cannot tell those apart;
/// see [`reconcile_presentation`]'s own doc comment.
fn align_by_value(p_items: &[OwnedValue], r_items: &[OwnedValue]) -> Vec<Option<usize>> {
    let mut buckets: HashMap<u64, VecDeque<usize>> = HashMap::new();
    for (i, v) in p_items.iter().enumerate() {
        buckets
            .entry(owned_value_align_hash(v))
            .or_default()
            .push_back(i);
    }
    r_items
        .iter()
        .map(|r_v| {
            let candidates = buckets.get_mut(&owned_value_align_hash(r_v))?;
            // The hash only narrows: equal values always share a bucket,
            // but a bucket can hold unequal ones (two i64 that round to the
            // same f64), and a NaN element equals nothing at all — so the
            // match is still decided by `==`.
            let pos = candidates.iter().position(|&p| p_items[p] == *r_v)?;
            candidates.remove(pos)
        })
        .collect()
}

/// Hash an [`OwnedValue`] consistently with its own `PartialEq`, for
/// [`align_by_value`]'s bucketing (#870).
///
/// `OwnedValue`'s equality is *jq value equality*, not structural, so this
/// has to agree with it on three points or equal values land in different
/// buckets and the alignment silently misses them:
///
/// 1. `Int`, `Float` and `NumberLiteral` compare across variants by `f64`
///    value, so all three hash through one canonical `f64`.
/// 2. `-0.0 == 0.0`, whose bit patterns differ — zero is normalized first.
/// 3. `Object` equality is order-independent (it mirrors `IndexMap`'s), so
///    fields are combined with a commutative fold rather than in order.
///
/// The converse is not required: unequal values may collide freely, since
/// [`align_by_value`] confirms every candidate with `==` anyway. NaN, which
/// equals nothing, therefore needs no special case here.
fn owned_value_align_hash(value: &OwnedValue) -> u64 {
    fn number_bits(n: f64) -> u64 {
        // `+0.0` and `-0.0` are equal but differently encoded.
        if n == 0.0 { 0.0_f64 } else { n }.to_bits()
    }

    fn hash_at_depth(value: &OwnedValue, depth: usize) -> u64 {
        assert_value_tree_depth(depth);
        let mut h = DefaultHasher::new();
        match value {
            OwnedValue::SpelledScalar(kind, _) => return hash_at_depth(&kind.canonical(), depth),
            OwnedValue::Null => 0_u8.hash(&mut h),
            OwnedValue::Bool(b) => (1_u8, b).hash(&mut h),
            OwnedValue::Int(i) => (2_u8, number_bits(*i as f64)).hash(&mut h),
            OwnedValue::Float(f) => (2_u8, number_bits(*f)).hash(&mut h),
            OwnedValue::NumberLiteral(repr, _) => {
                let n = match repr {
                    NumberRepr::Int(i) => *i as f64,
                    NumberRepr::Float(f) => *f,
                };
                (2_u8, number_bits(n)).hash(&mut h);
            }
            OwnedValue::String(s) => (3_u8, s).hash(&mut h),
            OwnedValue::Array(items) => {
                (4_u8, items.len()).hash(&mut h);
                for item in items {
                    hash_at_depth(item, depth + 1).hash(&mut h);
                }
            }
            OwnedValue::Object(fields) => {
                (5_u8, fields.len()).hash(&mut h);
                // Commutative: `{a: 1, b: 2}` and `{b: 2, a: 1}` are equal.
                let combined = fields.iter().fold(0_u64, |acc, (k, v)| {
                    let mut fh = DefaultHasher::new();
                    k.hash(&mut fh);
                    hash_at_depth(v, depth + 1).hash(&mut fh);
                    acc ^ fh.finish()
                });
                combined.hash(&mut h);
            }
        }
        h.finish()
    }

    hash_at_depth(value, 0)
}

/// `tree` of a first document's result without the head comment of a scalar root that a byte-order
/// mark left on the node (#7089). After a mark yq sets no header aside, so the comments ahead of
/// the content are the node's own head, which its encoder writes for a collection and not for a
/// scalar: `# lead` / `5` is `5` under `.` and `-P .`, `.a = 1` over the scalar and `. = 6` over a
/// scalar, mapping or sequence root is `5` and `6`, while `head_comment` still reads `lead`.
/// `cursor` is the node the result came from, or the document's root for a write.
fn without_scalar_root_head_after_bom<W: AsRef<[u64]> + Clone>(
    cursor: &YamlCursor<'_, W>,
    value: &OwnedValue,
    mut tree: CommentTree,
) -> CommentTree {
    let scalar = !matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_));
    if scalar && cursor.is_first_document_content() && cursor.follows_byte_order_mark() {
        let meta = tree.meta();
        if !meta.head_comment().is_empty() {
            *tree.meta_mut() = meta.with_head_foot(Vec::new(), meta.foot_comment().to_vec());
        }
    }
    tree
}

/// Reconcile a pristine (pre-write) presentation tree against a post-write
/// value (issue #739, ADR-0017's mechanism 1, applied to path-mutation
/// queries: `=`, `|=`, `+=`, `del()`, ...).
///
/// Verified against the pinned real `yq` binary: a node keeps its own
/// comment and style across a write as long as the write leaves it the
/// same *kind* (`Object`/`Array`/scalar) — regardless of whether its
/// *value* actually changed. `.b = 2` on `b: 1 # keep` still prints
/// `b: 2 # keep`; `.a = "new"` on `a: 'old'` still prints `a: 'new'`
/// (single-quote style survives even though the string content didn't).
/// Real `yq`'s in-place node-mutation model (go-yaml) explains why: `Set`
/// overwrites the existing `Node.Value` but never touches that node's own
/// `Style`/`LineComment`. Only a kind change (scalar becomes a container or
/// vice versa) discards them, since there's no such node to keep - matching
/// `.a = {"x": 1}` on `a: 'old'` dropping the quote style entirely (real
/// `yq`: `a:\n  x: 1`).
///
/// Walks `pristine_value`/`result_value` in lockstep rather than computing
/// which path(s) an expression's AST touches (`resolve_dynamic_indexes` in
/// `eval.rs`) and invalidating just those - this is exact for every
/// mutation shape uniformly (a single assign, a chained pipe of several, a
/// computed-key write, a `del()`) with no per-expression-shape logic, and
/// the YAML documents this rewrites are config-file-sized, not
/// data-file-sized.
///
/// `targets` closes what #870 filed against the lockstep walk. A pure
/// before/after value diff cannot tell "recursing into an untouched sibling
/// subtree" apart from "recursing into a subtree the write reshuffled" —
/// both look identical — so a write that moves an `Array`'s elements used
/// to hand each new element whichever old element now sits at its index.
/// [`collect_write_targets`] resolves the paths a write actually touched
/// straight from the AST (no `resolve_dynamic_indexes` plumbing needed, and
/// no dependence on the document), and the arms below use them to decide
/// what each result node may inherit:
///
/// - a `del()` gets an exact index remap ([`array_sources`]);
/// - a wholesale write of a **closed literal** ([`is_closed_literal`])
///   inherits nothing at all, matching yq's fresh construction;
/// - any other wholesale write of an array aligns by value
///   ([`align_by_value`]), but only where the alignment is real evidence of
///   movement rather than a coincidence of equal values;
/// - everything else stays positional, exactly as before #870.
///
/// An empty `targets` — a write whose path isn't static, e.g.
/// `.arr[(.i)] = 1` — falls back to the pre-#870 lockstep walk unchanged.
///
/// **Remaining gaps.** Both predate #870 and neither is a wrong *value*:
///
/// 1. Real `yq` carries presentation on *node identity*, which values can
///    only approximate. Under a genuine permutation of **equal** elements
///    the pairing is arbitrary: reversing `[a # c0, a # c1]` pairs `c0`
///    with the first `a` where `yq`, which knows the nodes, pairs `c1`.
/// 2. Object fields are matched by key, never aligned by value: a key names
///    the same node however the map is reordered, and aligning object
///    children by value would let one key inherit a *different* key's
///    comment — the very misattribution #870 is about.
///
/// (A `del` at an array index renumbers slots, so a static index from
/// another stage names one node before it and another after; the targets
/// are put in the coordinates the walk reads them in by
/// [`resolve_stage_order`], #2512. What stays on the positional walk is a
/// negative index into such an array, and a single stage whose `del`s
/// renumber each other.)
///
/// Closing (1) properly needs a node-identity model for the values
/// themselves (#865; #1351's alias redirect gives anchors and aliases that
/// identity, not arbitrary reshaped nodes).
fn reconcile_presentation(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    targets: &[WriteTarget],
) -> CommentTree {
    let relative: Vec<RelTarget<'_>> = targets
        .iter()
        .map(|t| (t.path.as_slice(), t.kind, t.fresh, t.copies, t.appends))
        .collect();
    reconcile_presentation_at_depth(pristine_value, pristine_tree, result_value, &relative, 0)
}

/// One stage of a write chain that [`reconcile_presentation_by_stage`] replays on an owned copy
/// of the document, without the evaluator (#7231).
enum ChainStage<'e> {
    /// A stage that passes the document through (`.`).
    Identity,
    /// `PATH = literal` or `PATH |= literal`: the closed literal, evaluated once.
    Set(Vec<PathStep>, OwnedValue, &'e Expr),
    /// `PATH = PATH2`: a static read of the document as the stage finds it.
    Copy(Vec<PathStep>, Vec<PathStep>, &'e Expr),
    /// `PATH += literal` over an array, a string or a mapping.
    Add(Vec<PathStep>, OwnedValue, &'e Expr),
    /// `del(PATH)`.
    Del(Vec<PathStep>),
}

/// The stages of `expr` when a later one writes at or below a path an earlier one wrote
/// (`.a = 5 | .a = [9]`, #7231), which [`reconcile_presentation`] cannot see from the document and
/// the final value alone: yq writes each stage onto the node the stage before left, and a node an
/// earlier write turned into a scalar, a collection of another kind or an empty one takes the style
/// of what the later write brings (`CandidateNode.UpdateFrom`). `None` for any other expression,
/// and for a chain with a stage that is not a static write of a literal, a static copy or a
/// `del`, which the caller reconciles at once, as before.
fn chained_write_stages<'e>(
    expr: &'e Expr,
    targets: &[WriteTarget],
) -> Option<Vec<ChainStage<'e>>> {
    // Two writes at least, or one whose literal has several values (`.a = (1, [2])`), which yq
    // writes one after the other; otherwise nothing can overlap.
    let several_values = || jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Comma(_)));
    if !targets.iter().any(|t| t.stage > 0) && !several_values() {
        return None;
    }
    let mut flat = Vec::new();
    flatten_pipe_stages(expr, &mut flat);
    let mut stages = Vec::new();
    for stage in flat {
        // A spelled key (#7999) needs the document each stage reads, which this plan does not
        // hold: it is the slot of its value, as before #7999, and a stage that finds a mapping
        // there cannot be applied, so the chain is reconciled whole.
        let static_path = |path: &Expr| {
            let mut steps = Vec::new();
            static_path_steps(path, &mut steps).then(|| {
                steps
                    .into_iter()
                    .map(|step| match step {
                        PathStep::Spelled(idx, _) => PathStep::Index(idx),
                        other => other,
                    })
                    .collect::<Vec<_>>()
            })
        };
        let literal = |value: &Expr| evaluate_input_quiet(&OwnedValue::Null, value);
        match strip_parens(stage) {
            stage if is_value_identity_stage(stage) => stages.push(ChainStage::Identity),
            // `=` writes each value of its right side in turn, the last one staying.
            Expr::Assign { path, value } if is_closed_literal(value) => {
                let path = static_path(path)?;
                for value in literal(value)? {
                    stages.push(ChainStage::Set(path.clone(), value, stage));
                }
            }
            // `|=` writes the first.
            Expr::Update { path, filter } if is_closed_literal(filter) => {
                let value = literal(filter)?.into_iter().next()?;
                stages.push(ChainStage::Set(static_path(path)?, value, stage));
            }
            Expr::Assign { path, value } => {
                stages.push(ChainStage::Copy(
                    static_path(path)?,
                    static_path(value)?,
                    stage,
                ));
            }
            Expr::CompoundAssign {
                path,
                op: AssignOp::Add,
                value,
            } if is_closed_literal(value) => {
                let [value] = <[OwnedValue; 1]>::try_from(literal(value)?).ok()?;
                stages.push(ChainStage::Add(static_path(path)?, value, stage));
            }
            Expr::Builtin(Builtin::Del(path)) => stages.push(ChainStage::Del(static_path(path)?)),
            _ => return None,
        }
    }
    // A later write at, above or below a node an earlier one wrote, or one an earlier copy read.
    let related = |p: &[PathStep], q: &[PathStep]| p.starts_with(q) || q.starts_with(p);
    let touched: Vec<(usize, &[PathStep])> = stages
        .iter()
        .enumerate()
        .flat_map(|(i, stage)| {
            let (written, read): (Option<&[PathStep]>, Option<&[PathStep]>) = match stage {
                ChainStage::Identity => (None, None),
                ChainStage::Set(path, ..) | ChainStage::Add(path, ..) | ChainStage::Del(path) => {
                    (Some(path), None)
                }
                ChainStage::Copy(path, source, _) => (Some(path), Some(source)),
            };
            written.into_iter().chain(read).map(move |p| (i, p))
        })
        .collect();
    let overlapping = stages.iter().enumerate().any(|(later, stage)| {
        let written = match stage {
            ChainStage::Identity => return false,
            ChainStage::Set(path, ..)
            | ChainStage::Add(path, ..)
            | ChainStage::Copy(path, ..)
            | ChainStage::Del(path) => path,
        };
        touched
            .iter()
            .any(|(earlier, p)| *earlier < later && related(written, p))
    });
    overlapping.then_some(stages)
}

/// [`reconcile_presentation`] one stage of `stages` at a time, each on the document the stage
/// before left (#7231), with the presentation a copy brings
/// ([`propagate_assign_copied_presentation`]) placed at its own stage. `None` when a stage cannot
/// be applied to the copy (a path through a scalar, an index before the start) or the replay does
/// not end at `result_value`; the caller then reconciles the whole query at once, as before.
fn reconcile_presentation_by_stage(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    stages: &[ChainStage<'_>],
) -> Option<CommentTree> {
    let mut value = pristine_value.clone();
    let mut tree = pristine_tree.clone();
    for stage in stages {
        let mut next = value.clone();
        let (targets, copy) = match stage {
            ChainStage::Identity => continue,
            ChainStage::Set(path, literal, expr) => {
                set_owned_at(&mut next, path, literal.clone())?;
                (collect_write_targets(expr, Some(&value))?, None)
            }
            ChainStage::Copy(path, source, expr) => {
                let read = read_owned_at(&value, source)?.clone();
                set_owned_at(&mut next, path, read)?;
                (collect_write_targets(expr, Some(&value))?, Some(*expr))
            }
            ChainStage::Add(path, literal, expr) => {
                let sum = added(read_owned_at(&value, path)?, literal)?;
                set_owned_at(&mut next, path, sum)?;
                (collect_write_targets(expr, Some(&value))?, None)
            }
            ChainStage::Del(path) => {
                del_owned_at(&mut next, path)?;
                let target = WriteTarget {
                    path: path.clone(),
                    kind: WriteKind::Del,
                    fresh: false,
                    copies: false,
                    stage: 0,
                    appends: false,
                };
                (vec![target], None)
            }
        };
        let path = match stage {
            ChainStage::Set(path, ..) | ChainStage::Add(path, ..) | ChainStage::Copy(path, ..) => {
                Some(path.as_slice())
            }
            ChainStage::Identity | ChainStage::Del(_) => None,
        };
        // A copy is judged against the target as the stage found it, the one node of the tree the
        // copy pass reads from it.
        let before = copy.map(|_| {
            path.and_then(|path| {
                let steps = resolved_tree_steps(&value, path)?;
                let node = comment_tree_at_path(&tree, &steps)?.clone();
                Some(tree_holding_only(&steps, node))
            })
            .unwrap_or_else(|| tree.clone())
        });
        reconcile_stage_in_place(&value, &mut tree, &next, &targets, path);
        if let (Some(expr), Some(before)) = (copy, before) {
            propagate_assign_copied_presentation(expr, &next, &value, &before, &mut tree);
        }
        value = next;
    }
    (value == *result_value).then_some(tree)
}

/// [`reconcile_presentation`] for one stage of a chain, in place: only the node at `path` when the
/// stage wrote over a node already there (a write changes nothing outside it), reconciled at its
/// own depth so it is not taken for a document root, and the whole document otherwise (a key or
/// item the write added, a `del`, a node whose tree has no member trees).
fn reconcile_stage_in_place(
    value: &OwnedValue,
    tree: &mut CommentTree,
    next: &OwnedValue,
    targets: &[WriteTarget],
    path: Option<&[PathStep]>,
) {
    let spliced = path.filter(|path| !path.is_empty()).and_then(|path| {
        let steps = resolved_tree_steps(value, path)?;
        let old = owned_value_at(value, &meta_path_of(&steps))?;
        let new = owned_value_at(next, &meta_path_of(&steps))?;
        let node = comment_tree_at_path_mut(tree, &steps)?;
        let relative: Vec<RelTarget<'_>> = targets
            .iter()
            .map(|t| {
                let rest = t
                    .path
                    .get(path.len()..)
                    .filter(|_| t.path.starts_with(path))?;
                Some((rest, t.kind, t.fresh, t.copies, t.appends))
            })
            .collect::<Option<_>>()?;
        *node = reconcile_presentation_at_depth(old, node, new, &relative, steps.len());
        Some(())
    });
    if spliced.is_none() {
        *tree = reconcile_presentation(value, tree, next, targets);
    }
}

/// A tree with `node` at `steps` and nothing else: an empty member for each item before an index,
/// no other field. It reads as the full tree at `steps`.
fn tree_holding_only(steps: &[TreeStep<'_>], node: CommentTree) -> CommentTree {
    steps.iter().rev().fold(node, |inner, step| match step {
        TreeStep::Key(k) => CommentTree::object(
            NodeMeta::empty(),
            IndexMap::from([((*k).to_string(), inner)]),
            IndexMap::new(),
        ),
        TreeStep::Index(i) => {
            let mut items: Vec<CommentTree> = (0..*i).map(|_| CommentTree::empty()).collect();
            items.push(inner);
            CommentTree::array(NodeMeta::empty(), items)
        }
    })
}

/// `path` as tree steps into `value`, a negative index counted from the end of its array; `None`
/// where the path leaves the document.
fn resolved_tree_steps<'p>(value: &OwnedValue, path: &'p [PathStep]) -> Option<Vec<TreeStep<'p>>> {
    let mut node = value;
    let mut steps = Vec::with_capacity(path.len());
    for step in path {
        match (node, step) {
            (OwnedValue::Object(fields), PathStep::Key(k)) => {
                node = fields.get(k.as_str())?;
                steps.push(TreeStep::Key(k));
            }
            (OwnedValue::Array(items), PathStep::Index(i)) => {
                let at = resolved_index(*i, items.len())?;
                node = items.get(at)?;
                steps.push(TreeStep::Index(at));
            }
            _ => return None,
        }
    }
    Some(steps)
}

/// `left + right` for the kinds [`ChainStage::Add`] replays: two arrays, two strings or two
/// mappings (the right side's entries over the left's). `None` for any other pair.
fn added(left: &OwnedValue, right: &OwnedValue) -> Option<OwnedValue> {
    Some(match (left, right) {
        (OwnedValue::Array(l), OwnedValue::Array(r)) => {
            OwnedValue::Array(l.iter().chain(r.iter()).cloned().collect::<Vec<_>>().into())
        }
        (OwnedValue::String(l), OwnedValue::String(r)) => {
            OwnedValue::String(format!("{}{}", **l, **r).into())
        }
        (OwnedValue::Object(l), OwnedValue::Object(r)) => {
            let mut merged = l.clone();
            for (key, value) in r {
                merged.insert(key.clone(), value.clone());
            }
            OwnedValue::Object(merged)
        }
        _ => return None,
    })
}

/// The index `i` names in an array of `len` items, counting a negative one from the end.
fn resolved_index(i: i64, len: usize) -> Option<usize> {
    if i < 0 {
        usize::try_from(i64::try_from(len).ok()? + i).ok()
    } else {
        usize::try_from(i).ok()
    }
}

/// The node at `path` in `value`, or `None` where the path leaves the document.
fn read_owned_at<'v>(value: &'v OwnedValue, path: &[PathStep]) -> Option<&'v OwnedValue> {
    let mut node = value;
    for step in path {
        node = match (node, step) {
            (OwnedValue::Object(fields), PathStep::Key(k)) => fields.get(k.as_str())?,
            (OwnedValue::Array(items), PathStep::Index(i)) => {
                items.get(resolved_index(*i, items.len())?)?
            }
            _ => return None,
        };
    }
    Some(node)
}

/// Write `new` at `path` in `node` as an assignment does: a missing key or a `null` is created, an
/// index past the end pads with `null`. `None` for a path through a scalar or an index before the
/// start, which the caller does not try to model.
fn set_owned_at(node: &mut OwnedValue, path: &[PathStep], new: OwnedValue) -> Option<()> {
    let Some((step, rest)) = path.split_first() else {
        *node = new;
        return Some(());
    };
    match step {
        PathStep::Key(k) => {
            if matches!(node, OwnedValue::Null) {
                *node = OwnedValue::Object(IndexMap::new().into());
            }
            let OwnedValue::Object(fields) = node else {
                return None;
            };
            if fields.get(k.as_str()).is_none() {
                fields.insert(k.clone(), OwnedValue::Null);
            }
            set_owned_at(fields.get_mut(k.as_str())?, rest, new)
        }
        PathStep::Index(i) => {
            if matches!(node, OwnedValue::Null) {
                *node = OwnedValue::Array(Vec::new().into());
            }
            let OwnedValue::Array(items) = node else {
                return None;
            };
            let at = resolved_index(*i, items.len())?;
            let mut items = items.make_vec();
            if at >= items.len() {
                items.resize(at + 1, OwnedValue::Null);
            }
            set_owned_at(&mut items[at], rest, new)
        }
        // A chain stage's path is static (`static_path_steps`), so it holds no `Each`, and
        // `chained_write_stages` has made a spelled key an index.
        PathStep::Each | PathStep::Spelled(..) => None,
    }
}

/// Remove the node at `path` from `node` as `del` does; a path that is not there removes nothing.
/// `None` for a path through a scalar.
fn del_owned_at(node: &mut OwnedValue, path: &[PathStep]) -> Option<()> {
    let (step, rest) = path.split_first()?;
    match (node, step) {
        (OwnedValue::Null, _) => Some(()),
        (OwnedValue::Object(fields), PathStep::Key(k)) if rest.is_empty() => {
            fields.shift_remove(k.as_str());
            Some(())
        }
        (OwnedValue::Object(fields), PathStep::Key(k)) => match fields.get_mut(k.as_str()) {
            Some(child) => del_owned_at(child, rest),
            None => Some(()),
        },
        (OwnedValue::Array(items), PathStep::Index(i)) => {
            let Some(at) = resolved_index(*i, items.len()).filter(|at| *at < items.len()) else {
                return Some(());
            };
            let mut items = items.make_vec();
            if rest.is_empty() {
                items.remove(at);
                Some(())
            } else {
                del_owned_at(&mut items[at], rest)
            }
        }
        _ => None,
    }
}

/// Whether a plain `=` chain in `expr` has a stage whose right side is not a closed literal
/// (#6880): `propagate_assign_copied_presentation` and `propagate_assign_spellings` then read the
/// source node's subtree of the tree by path and shape (`.c = .a`, `.c = (.a // 0)`), so a
/// subtree collapsed to the empty tree is not the same input to them. A write of a literal
/// (`.zzz = 1`, `.a = {"b": 2}`) and every other kind of write (`|=`, `+=`, `del()`, ...) read
/// no source.
fn assign_reads_tree_by_shape(expr: &Expr) -> bool {
    is_plain_assign_chain(expr)
        && collect_assign_chain(expr).map_or(true, |stages| {
            !stages.iter().all(|(_, value)| is_closed_literal(value))
        })
}

/// [`assert_value_tree_depth`] for every node of `value`, `depth` being the level of its root:
/// what [`reconcile_presentation_at_depth`] would have checked on the way down, for the
/// walk it skips over a pristine tree that says nothing (#6880). Allocates nothing.
fn assert_value_depth_below(value: &OwnedValue, depth: usize) {
    assert_value_tree_depth(depth);
    match value {
        OwnedValue::Object(members) => members
            .values()
            .for_each(|v| assert_value_depth_below(v, depth + 1)),
        OwnedValue::Array(items) => items
            .iter()
            .for_each(|v| assert_value_depth_below(v, depth + 1)),
        _ => {}
    }
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1005) — see that constant's own doc comment for why. `result_value` is
/// the evaluated filter output, which can be constructed via `reduce`/
/// `foreach`/etc. with no adversarial document involved on either side.
fn reconcile_presentation_at_depth(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    result_value: &OwnedValue,
    targets: &[RelTarget<'_>],
    depth: usize,
) -> CommentTree {
    assert_value_tree_depth(depth);
    // #6880: a collection whose pristine tree is `Silent` has nothing to carry across a write
    // that leaves it a collection of the same kind. Every arm below reads the pristine
    // tree only through `meta()`, `field()`, `at_index()` and the key map, which are all empty
    // for it, and writes metadata out of what it read, so each node they would build is empty
    // too. Skipping the walk is the same answer without a second tree the size of the document.
    // A kind change goes on to its own arm, which can keep a mark of the pristine node. (A
    // `Leaf` over a collection, which a write that changed a node's kind leaves, is not this:
    // it takes the arms below, as it did before.)
    if let CommentTree::Silent(_) = pristine_tree {
        let kept = match (pristine_value, result_value) {
            (OwnedValue::Object(_), OwnedValue::Object(_)) => Some(SilentKind::Object),
            (OwnedValue::Array(_), OwnedValue::Array(_)) => Some(SilentKind::Array),
            _ => None,
        };
        if let Some(kind) = kept {
            assert_value_depth_below(result_value, depth);
            return CommentTree::Silent(kind);
        }
    }
    match (pristine_value, result_value) {
        (OwnedValue::Object(p_fields), OwnedValue::Object(r_fields)) => {
            let own_meta = grown_container_meta(
                pristine_tree.meta(),
                p_fields.is_empty() && !r_fields.is_empty() && !has_copy_here(targets),
            );
            let mut fields = IndexMap::new();
            let mut key_comments = IndexMap::new();
            // A closed literal built every field here, so none of them can
            // have inherited anything: real yq prints `.o = {"a": "1"}` with
            // no comment on `a`, even where the value is unchanged.
            let fresh_write = has_fresh_set_here(targets);
            for (k, r_v) in r_fields {
                // Object children are otherwise matched by key: a key names
                // the same node before and after a write however the map is
                // reordered, so there is no position to misattribute across
                // (verified: `yq '.o = {"b": .o.b, "a": .o.a}'` keeps each
                // field's own comment with its own key). See this function's
                // doc comment for the object-side gap this leaves open.
                let child_targets = descend_key(targets, k);
                // #4113: a key this filter removed and wrote again is a new node, not the old
                // one: it keeps none of the old key's properties (below) and nothing beneath
                // it, unless the write copied another node onto it (`= .j`, `= $x`), whose own
                // presentation then comes along.
                let recreated = key_deleted_here(targets, k);
                let child = match p_fields
                    .get(k)
                    .filter(|_| !fresh_write && (!recreated || has_copy_here(&child_targets)))
                {
                    Some(p_v) => reconcile_presentation_at_depth(
                        p_v,
                        pristine_tree.field(k),
                        r_v,
                        &child_targets,
                        depth + 1,
                    ),
                    None => CommentTree::empty(),
                };
                fields.insert(k.clone(), child);
                // A key's own trailing comment (#765) belongs to the key's
                // line, not its value, so it survives regardless of
                // whether the value under it changed - only a removed key
                // (not iterated here, since this loop is over `r_fields`)
                // drops it. The "deferred value materialized as nothing"
                // flag, though, is re-derived from `r_v`, not copied from
                // pristine: a write that gives the key a real value must
                // not carry over a stale "absent" flag, or
                // `key_comment_if_value_absent`'s own consumer
                // (`emit_yaml_value`'s block-mapping arm) renders only the
                // key and comment, silently dropping the write's value
                // entirely (found in review).
                //
                // #3601: how the key was quoted rides the same entry and
                // survives the same way - `.zz = 1` leaves `"1": 3` alone -
                // and is dropped on the same terms (`fresh_write`).
                if let CommentTree::Object(_, _, pristine_keys) = pristine_tree {
                    let carried = pristine_keys
                        .get(k)
                        .filter(|_| !fresh_write && !recreated)
                        .and_then(|meta| meta.carried_over(matches!(r_v, OwnedValue::Null), true));
                    if let Some(meta) = carried {
                        key_comments.insert(k.clone(), meta);
                    }
                }
            }
            CommentTree::object(own_meta, fields, key_comments)
        }
        (OwnedValue::Array(p_items), OwnedValue::Array(r_items)) => {
            let own_meta = grown_container_meta(
                pristine_tree.meta(),
                p_items.is_empty() && !r_items.is_empty() && !has_copy_here(targets),
            );
            // #870: which pristine slot each result slot really came from —
            // identity unless a write at this node moved things.
            let sources = array_sources(p_items, r_items, targets);
            // #7070: a string literal a write appends to the sequence takes the quote style of
            // its first element, as yq copies that node's `Style` onto the new one: a single or
            // double quote, or a literal or folded block (`|-` for a string with no final newline).
            // Every write of the pipe that appended one accounts for one element past the old end.
            let appenders = targets
                .iter()
                .filter(|(steps, kind, _, _, appends)| {
                    steps.is_empty() && *kind == WriteKind::Set && *appends
                })
                .count();
            // A closed literal written to the sequence first (`.a = ["p"] | .a += "z"`) has no quoted
            // first element to copy: the pristine one is gone.
            let appended_style = (appenders > 0
                && !has_fresh_set_here(targets)
                && !p_items.is_empty()
                && r_items.len() == p_items.len() + appenders
                && r_items[p_items.len()..]
                    .iter()
                    .all(|item| matches!(item, OwnedValue::String(_))))
            .then(|| pristine_tree.at_index(0).style())
            .filter(|style| matches!(*style, "single" | "double" | "literal" | "folded"));
            let items = r_items
                .iter()
                .enumerate()
                .map(|(i, r_v)| {
                    let child_targets = descend_index(targets, i, r_items.len());
                    match sources[i].and_then(|p| p_items.get(p).map(|p_v| (p, p_v))) {
                        Some((p, p_v)) => reconcile_presentation_at_depth(
                            p_v,
                            pristine_tree.at_index(p),
                            r_v,
                            &child_targets,
                            depth + 1,
                        ),
                        None => match appended_style {
                            Some(style) if i >= p_items.len() => {
                                CommentTree::leaf(NodeMeta::from_comment_and_style(None, style))
                            }
                            _ => CommentTree::empty(),
                        },
                    }
                })
                .collect();
            CommentTree::array(own_meta, items)
        }
        // A kind change (container <-> scalar, or Object <-> Array) is a
        // fresh node with no presentation memory of its own -- except an
        // anchor *declaration*, which is identity rather than presentation:
        // `&x` names the *position*, and the position survives the write
        // just like it does in the both-scalars arm below (#1359). `Leaf` is
        // correct even when `result_value` is itself a container: every
        // descent into a child (`CommentTree::at_index`/`field`) already
        // falls back to the empty tree for a non-matching variant, the same
        // outcome a freshly-built `Array`/`Object` with empty children would
        // give, and a kind-changed node's children carry no presentation
        // memory of their own either way. Style is still dropped, since it
        // describes nothing that survived the kind change, and so is the comment
        // unless the new value fits on the comment's line (#5258, below). A document
        // root, which a write rewrote, keeps its head and foot comments, #4997; see
        // [`kind_changed_leaf`]. [`enforce_anchor_soundness`], run afterwards, is what
        // decides whether a carried `Declares` mark is still emittable.
        //
        // An `Aliases` mark is handled differently (found in review): unlike
        // a declaration, it isn't this node's own identity, it's a reference
        // to someone else's. A write landing exactly *at* an alias position
        // is a rebind that drops the reference -- the same rule the
        // both-scalars arm's own doc comment cites via #1351 -- so it only
        // survives here when this position was never itself a write target,
        // i.e. its kind changed purely as a side effect of mirroring its
        // anchor's own new value (an "untouched copy", #1351's own term).
        // Checking `targets` rather than always dropping the mark matters:
        // an untouched alias elsewhere in the same document (`c: *x` when
        // only `.a`/`.b` are written) must keep referring to its anchor.
        // Checking it rather than always *keeping* the mark matters too --
        // for a target ending exactly here, [`propagate_assign_alias_marks`]
        // (#2497) actively re-derives the mark after a plain `=`/chain-of-`=`
        // write, but it does not cover `|=`/`+=`/other compound writes, which
        // would otherwise have only `enforce_anchor_soundness`'s coincidental
        // value-equality check as a backstop -- unsound, since
        // `.b |= 5 | .a = 5` on `b: *x` can make `.b`'s freshly-written value
        // equal `.a`'s by coincidence, wrongly keeping `*x`.
        (OwnedValue::Object(_) | OwnedValue::Array(_), _)
        | (_, OwnedValue::Object(_) | OwnedValue::Array(_)) => {
            // The document's own comments follow a write that changed its kind (#4997); a
            // computed result with no write in it (`[.d]`) is not the document.
            let rewrites_the_document = depth == 0 && !targets.is_empty();
            let container_result =
                matches!(result_value, OwnedValue::Object(_) | OwnedValue::Array(_));
            // A node's own same-line comment stays with it (#5258): beside an empty `{}` / `[]`
            // or a scalar it stays on the line. A non-empty block container breaks the line, and
            // yq's encoder then holds the comment and writes it on a later line (`- 5 # own` /
            // `- 6` written `.[0] = {"a": 1}` is `- a: 1` / `- 6 # own`, #7230), which
            // [`defer_held_line_comments`] places once the whole document is known. A document
            // root keeps no comment beside a scalar or a non-empty container, as before: nothing
            // follows it in the document for a held comment to reach.
            let keeps_line_comment = match result_value {
                OwnedValue::Object(fields) => fields.is_empty() || !rewrites_the_document,
                OwnedValue::Array(items) => items.is_empty() || !rewrites_the_document,
                _ => !rewrites_the_document,
            };
            kind_changed_leaf(
                pristine_tree,
                targets,
                rewrites_the_document.then_some(container_result),
                keeps_line_comment,
            )
        }
        // Both scalars, any variant/value: same node, only its value
        // changed - its own comment, style and anchor mark survive. Real
        // `yq` keeps `&x` across `.a = 99` for the same reason it keeps the
        // comment: the write overwrites the node's value, not its identity
        // (#763). Whether a surviving `*x` mark is still *emittable* is a
        // separate question, settled afterwards by
        // [`enforce_anchor_soundness`] once the whole result is known.
        //
        // #4078: a written node keeps a custom tag (`!Ref`, `!Foo`) but not a core
        // one, which follows the new value's type (`!!str "dq"` written `5` is `5`).
        _ => written_scalar_leaf(pristine_tree, targets, pristine_value, result_value),
    }
}

/// The meta a container keeps across a write: its own, except that an empty flow `{}` / `[]` that a
/// write gave its first child (`grown`) is block-styled (#4849). go-yaml's emitter writes a flow
/// container in flow only while it is empty -- the one spelling an empty container has -- and a
/// non-empty one keeps its flow style, so a source `{b: 1}` stays flow when written into. A write
/// that copies another node onto the container brings that node's presentation instead, so the
/// caller does not call it grown. Out of line for the reason [`kind_changed_leaf`] is.
#[inline(never)]
fn grown_container_meta(meta: &NodeMeta, grown: bool) -> NodeMeta {
    if grown && meta.style == "flow" {
        // The comment beside `{}` / `[]` stays with the node, which is a block now: yq's encoder
        // holds it for a later line, which [`defer_held_line_comments`] places (#7230).
        meta.with_style("")
    } else {
        meta.clone()
    }
}

/// The tree for a node whose kind changed (container <-> scalar): it keeps an anchor
/// declaration, a custom tag, at the document root the preamble and, when `keeps_line_comment`, its
/// same-line comment (#5258), never the rest -- except
/// that the root of a document a write rewrote keeps the document's head comment and, for a
/// container, its foot (#4997).
/// Out of line so `reconcile_presentation_at_depth`'s recursive frame stays small (its
/// #1005 depth-guard test overflows under coverage instrumentation otherwise).
#[inline(never)]
fn kind_changed_leaf(
    pristine_tree: &CommentTree,
    targets: &[RelTarget<'_>],
    // `Some(container)` at the root of a document a write has rewritten, `container` being whether
    // the new root is a mapping or sequence (#4997).
    rewritten_document: Option<bool>,
    // The node's same-line comment stays beside the new value (#5258): the value fits on the
    // line (an empty `{}` / `[]`, or a scalar below the document root).
    keeps_line_comment: bool,
) -> CommentTree {
    let is_write_target = targets.iter().any(|(steps, ..)| steps.is_empty());
    let anchor = match &pristine_tree.meta().anchor {
        mark @ Some(AnchorMark::Declares(_)) => mark.clone(),
        mark @ Some(AnchorMark::Aliases(_)) if !is_write_target => mark.clone(),
        _ => None,
    };
    let tag = pristine_tree.meta().tag().filter(|tag| is_custom_tag(tag));
    let mut meta = NodeMeta::empty_with_anchor(anchor)
        .with_tag(tag.map(str::to_string))
        .with_preamble(pristine_tree.meta().preamble().map(str::to_string));
    if keeps_line_comment {
        meta.comment.clone_from(&pristine_tree.meta().comment);
        // Only an empty `{}` / `[]` keeps it at the root, and the root prints the comment beside
        // it only when it is flow-styled (the one spelling an empty container has).
        if rewritten_document == Some(true) {
            meta = meta.with_style("flow");
        }
    }
    // The comments around a document stay around whatever it is rewritten to: `# c` / `null`
    // written `.a = 1` is `# c` / `a: 1`, and so is a comment-only file. The head always; the
    // foot with a container, which prints it (a scalar root does not).
    let meta = match rewritten_document {
        // A nested node keeps the standalone comments around it: yq holds them on the key, which a
        // write over the value does not touch (`a: 1` / `# c` / blank / `d: 2` written `.a = {}` keeps `# c`).
        None => meta.with_head_foot_of(
            pristine_tree.meta().head_comment().to_vec(),
            pristine_tree.meta().foot_comment().to_vec(),
            pristine_tree.meta(),
        ),
        Some(container) => meta.with_head_foot_of(
            pristine_tree.meta().head_comment().to_vec(),
            if container {
                pristine_tree.meta().foot_comment().to_vec()
            } else {
                Vec::new()
            },
            pristine_tree.meta(),
        ),
    };
    CommentTree::leaf(meta)
}

/// The tree for a scalar a write may have changed (see [`written_scalar_meta`]); out of
/// line for the same reason as [`kind_changed_leaf`].
#[inline(never)]
fn written_scalar_leaf(
    pristine_tree: &CommentTree,
    targets: &[RelTarget<'_>],
    pristine_value: &OwnedValue,
    result_value: &OwnedValue,
) -> CommentTree {
    CommentTree::leaf(written_scalar_meta(
        pristine_tree.meta(),
        !same_scalar(pristine_value, result_value),
        // A closed literal written right here (`.a = true`) brings its own text, even
        // when the value is the one the node already had (#3028).
        has_fresh_set_here(targets),
        pristine_value,
        result_value,
    ))
}

/// The metadata a scalar keeps once a write has run over it. Untouched, all of it. Written,
/// it loses a core tag unless the new value has that type (a core tag follows the value's
/// type: `!!str 1` written `"x"` stays `!!str`, written `5` is `5`) and a quoted spelling the
/// new value cannot carry (a number is not written quoted), but keeps a custom tag (#4078).
fn written_scalar_meta(
    meta: &NodeMeta,
    changed: bool,
    rewritten_by_literal: bool,
    before: &OwnedValue,
    now: &OwnedValue,
) -> NodeMeta {
    if !changed {
        return if rewritten_by_literal {
            meta.with_spelling(None)
        } else {
            meta.clone()
        };
    }
    let now_core = core_tag_of(now);
    // The quoting stays while the node's type stays: a string; a value of the type its
    // core tag already names (`!!int "5"` written `6` is `!!int "6"`); or, behind a
    // custom tag, a value of the type the quoted text itself reads as (`!Foo "5"` written
    // `6` is `!Foo "6"`, `!Foo "5x"` written `6` is `!Foo 6`).
    let keeps_style = now_core == "!!str"
        || match meta.tag() {
            Some(tag) if is_custom_tag(tag) => {
                matches!(before, OwnedValue::String(text) if implicit_core_tag(text) == now_core)
            }
            Some(tag) => tag == now_core,
            None => false,
        };
    let meta_now = meta
        .with_style(if keeps_style { meta.style } else { "" })
        .with_spelling(None);
    match meta.tag() {
        Some(tag) if !is_custom_tag(tag) && tag != now_core => meta_now.with_tag(None),
        _ => meta_now,
    }
}

/// Whether a write left a scalar as it was: the same type and the same value, however
/// each side carries it (`Int(31)` and the literal `0x1F` are one value; `1` and `1.0`
/// are not, they are an `!!int` and a `!!float`).
fn same_scalar(a: &OwnedValue, b: &OwnedValue) -> bool {
    core_tag_of(a) == core_tag_of(b)
        && match (a, b) {
            (OwnedValue::Null, OwnedValue::Null) => true,
            (OwnedValue::Bool(x), OwnedValue::Bool(y)) => x == y,
            (OwnedValue::String(x), OwnedValue::String(y)) => x == y,
            (
                OwnedValue::Int(x) | OwnedValue::NumberLiteral(NumberRepr::Int(x), _),
                OwnedValue::Int(y) | OwnedValue::NumberLiteral(NumberRepr::Int(y), _),
            ) => x == y,
            (
                OwnedValue::Float(x) | OwnedValue::NumberLiteral(NumberRepr::Float(x), _),
                OwnedValue::Float(y) | OwnedValue::NumberLiteral(NumberRepr::Float(y), _),
            ) => x == y || (x.is_nan() && y.is_nan()),
            _ => false,
        }
}

/// The core tag YAML's type resolution gives a value.
fn core_tag_of(value: &OwnedValue) -> &'static str {
    match value {
        OwnedValue::Null => "!!null",
        OwnedValue::Bool(_) => "!!bool",
        OwnedValue::SpelledScalar(kind, _) => core_tag_of(&kind.canonical()),
        OwnedValue::Int(_) | OwnedValue::NumberLiteral(NumberRepr::Int(_), _) => "!!int",
        OwnedValue::Float(_) | OwnedValue::NumberLiteral(NumberRepr::Float(_), _) => "!!float",
        OwnedValue::String(_) => "!!str",
        OwnedValue::Array(_) => "!!seq",
        OwnedValue::Object(_) => "!!map",
    }
}

/// The core tag a plain scalar with this text would resolve to.
fn implicit_core_tag(text: &str) -> &'static str {
    match text {
        "null" | "Null" | "NULL" | "~" | "" => "!!null",
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => "!!bool",
        _ if text.parse::<i64>().is_ok() => "!!int",
        _ if text.parse::<f64>().is_ok() => "!!float",
        _ => "!!str",
    }
}

/// A tag that is not one of YAML's own (`!!str`, `!!map`, ...): an application tag
/// (`!Ref`, `!Foo`, `!<tag:example.com,2000:x>`), which yq keeps on a node whose value
/// a write replaces.
fn is_custom_tag(tag: &str) -> bool {
    !tag.starts_with("!!")
}

/// What a `--split-exp` run knows about the files it names (#7028): the paths written so far, to warn
/// when one is written twice, and the output format the run was asked for, which decides the extension
/// yq appends to a name that has none. `OutputConfig` cannot say the latter, since an encoder format
/// (`-o=props` and the rest) runs as a YAML-output run over the encoded text.
///
/// It also holds the output encoder of the run, if there is one (#7036): without `--split-exp` the
/// program is wrapped in it, so every result is the encoded text, but a name expression has to read the
/// result itself (`-o=props -s '.a'` names the file after `.a`, not after `a = 1`). A split run leaves
/// the program unwrapped and encodes each result here, after its name is known.
struct SplitFiles {
    written: std::collections::HashSet<String>,
    name_format: OutputFormat,
    encoder: Option<Expr>,
    /// Set when the encoder refused a result, or the name expression raised an error, and yq's
    /// stop-at-the-first-error rule ends the run (#2810, #7036, #7065): the loops stop writing.
    run_ended: bool,
    /// Whether an earlier result of the run has been written (#7053). yq writes every file through
    /// one printer, which keeps its "document already printed" state across them: the first result
    /// of a document after the run's first is written with the `---` separator, as it is on stdout.
    doc_streamed: bool,
}

impl SplitFiles {
    fn new(name_format: OutputFormat, encoder: Option<Expr>) -> Self {
        Self {
            written: std::collections::HashSet::new(),
            name_format,
            encoder,
            run_ended: false,
            doc_streamed: false,
        }
    }
}

/// Where a result stands in a `--split-exp` run (#7053).
#[derive(Clone, Copy)]
struct SplitPosition {
    /// Its zero-based output index, which `$index` is bound to.
    output_index: i64,
    /// The first result its document produced.
    first_in_doc: bool,
}

/// Evaluate `split_expr` against `result` with `$index` bound to
/// `output_index`, name the file after the first value it produces as yq does
/// (see below), and write `result` (serialized through `output_config`, color
/// forced off, matching `--inplace`) to that path.
///
/// The name is the first value's scalar text (#7029): a string as it is, a number,
/// boolean or `null` as it prints, and nothing for a mapping, a sequence or no value, as
/// yq v4.53.3 does; later values are ignored. An error the expression raises is
/// reported through `sink` — the same "continue, exit 1 at the end" convention used
/// for other uncaught evaluation errors in this file — rather than aborting
/// the run outright.
///
/// `at.first_in_doc` says `result` is the first its document produced (#7053): only then does the
/// printer's document separator come before it (never before the run's first result, never under
/// `--no-doc`, and only for the encodings that write one), where two results of one document are
/// written back to back as they are on stdout (#2486).
fn write_split_result(
    result: &OwnedValue,
    comments: &CommentTree,
    split_expr: &Expr,
    at: SplitPosition,
    output_config: &OutputConfig,
    files: &mut SplitFiles,
    sink: &mut ErrorSink,
) -> Result<()> {
    let SplitPosition {
        output_index,
        first_in_doc,
    } = at;
    let index_val = OwnedValue::Int(output_index);
    let per_result_expr = jq::substitute_vars(split_expr, [("index", &index_val)]);

    // Snapshotted before evaluating the split-filename expression, so the
    // check below can tell "this call's own expression halted" from "the
    // *main* expression already halted and `result` is an output-bearing
    // `Partial` prefix that still owes its file" (#791): `sink.halted()` is
    // sticky for the whole run (`request_halt`'s "first halt wins"), so
    // without this snapshot every `write_split_result` call after a
    // mid-stream halt would misread the already-set flag as its own and
    // skip writing a result that must still be split out.
    let halted_before = sink.halted().is_some();

    let reports_before = sink.report_count();
    let program_errors_before = sink.program_error_count();
    let filename_results = evaluate_input(result, &per_result_expr, sink)?;

    // #7065: an error the name expression raises ends the run as one the program raises does
    // (#2810): yq has written the files before it and writes none after it.
    if sink.ends_run_since(program_errors_before) {
        files.run_ended = true;
        return Ok(());
    }

    // halt/halt_error (#791) inside *this* split expression: not a
    // diagnostic (no `report_count` bump), so an empty result must be
    // checked before the `[]` arms below, or it would be misreported as
    // "produced no output". But a halt that already produced a value (e.g.
    // `"out\($index).yml", halt`) must still fall through to the match below
    // so that value gets written -- only bail early when the halt left
    // nothing behind, or a legitimately-produced filename is silently lost.
    if !halted_before && sink.halted().is_some() && filename_results.is_empty() {
        return Ok(());
    }

    // #7029: yq names the file after the *first* value the expression produced, as that node's scalar
    // text: a number, a boolean or `null` is spelled as it prints (`1.yml`, `null.yml`), and a mapping,
    // a sequence or no value at all is an empty name (`.yml`). Later values are ignored. What yq does
    // not do is refuse any of them, so none is an error here either; an error the expression itself
    // raised was reported by `evaluate_input` (`report_count()` is what tells this call's apart from
    // an earlier result's, #715 follow-up).
    if filename_results.is_empty() && sink.report_count() > reports_before {
        return Ok(());
    }
    let filename = filename_results
        .first()
        .map(jq::yq_node_scalar_text)
        .unwrap_or_default();

    // #7028: yq names the file `<expression result>.<extension>` unless the result already ends in one.
    let filename = split_exp_file_name(&filename, files.name_format);
    if !files.written.insert(filename.clone()) {
        eprintln!("Warning: --split-exp path '{filename}' written more than once; overwriting");
    }

    // #7029: yq's help says "The necessary directories will be created".
    create_split_exp_directories(&filename)?;
    let write_failure = || format!("failed to write --split-exp output file: {filename}");

    // #7036: the result is encoded here, once its name is known. yq opens the file before it encodes,
    // so a result the encoder refuses (`-o=csv` over a mapping) leaves an empty file behind (written
    // below, only for that case) and the error is reported as usual.
    let encoded;
    let (content, content_comments) = match &files.encoder {
        None => (result, comments),
        Some(encoder) => {
            let errors_before_encode = sink.program_error_count();
            encoded = evaluate_input(result, encoder, sink)?;
            match encoded.as_slice() {
                [text @ OwnedValue::String(_)] => (text, &CommentTree::empty()),
                // The refusal was reported by `evaluate_input` through `sink`. The file yq had already
                // opened is left empty, and under its stop-at-the-first-error rule no later one is written.
                _ => {
                    std::fs::write(&filename, b"").with_context(write_failure)?;
                    files.run_ended = sink.ends_run_since(errors_before_encode);
                    return Ok(());
                }
            }
        }
    };

    let mut buf = Vec::new();
    let mut no_color_config = output_config.clone();
    no_color_config.use_color = false;
    // The separator opens a file that is not the run's first, so the byte before it is no document's
    // end and `-0`'s terminator is not to be guarded. JSON has no separator; every encoder but kyaml
    // is `--no-doc` (see `run_yq`).
    if first_in_doc && no_color_config.output_format == OutputFormat::Yaml {
        emit_yaml_doc_separator(
            &mut buf,
            &mut files.doc_streamed,
            true,
            no_color_config.no_doc,
            Terminator::Newline,
        )?;
    }
    output_value(&mut buf, content, content_comments, &no_color_config, None)?;
    std::fs::write(&filename, &buf).with_context(write_failure)
}

/// The directory yq creates for a `--split-exp` file (#7029): Go's `filepath.Dir`, which is
/// the path with its last element removed and the rest *lexically cleaned* (`.` and empty elements
/// dropped, `x/..` folded away), `.` when nothing is left. So `d/../x.yml` has the directory `.`, nothing
/// is created, and the write fails on the missing `d` as yq's does.
fn split_exp_directory(path: &str) -> std::path::PathBuf {
    use std::path::{Component, Path, PathBuf};
    let mut cleaned: Vec<Component<'_>> = Vec::new();
    let parent = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
    for component in parent.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match cleaned.last() {
                Some(Component::Normal(_)) => {
                    cleaned.pop();
                }
                // `/..` is `/`, and a leading `..` stays.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => cleaned.push(component),
            },
            other => cleaned.push(other),
        }
    }
    let dir: PathBuf = cleaned.iter().collect();
    if dir.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        dir
    }
}

/// `os.MkdirAll(filepath.Dir(path), 0750)`: every missing directory of the file's path, with mode `0750`
/// (less the umask) on Unix. A component that exists and is not a directory is an error (#7029).
fn create_split_exp_directories(path: &str) -> Result<()> {
    let dir = split_exp_directory(path);
    // The directory of a bare name is the working one: nothing to make, and a run that splits into it
    // would otherwise ask the OS once per result.
    if dir == std::path::Path::new(".") {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o750);
    builder
        .create(&dir)
        .with_context(|| format!("failed to create --split-exp directory: {}", dir.display()))
}

/// The extension yq (v4.53.3) appends to a `--split-exp` file name for `format` (#7028): `json` and
/// `properties` for those two encoders, `yml` for every other, `xml`, `toml`, `csv` and `lua` among
/// them (captured per `-o`, not inferred).
fn split_exp_extension(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Json => "json",
        OutputFormat::Props => "properties",
        // Listed, not a wildcard, so a new format has to choose its extension here.
        OutputFormat::Yaml
        | OutputFormat::Auto
        | OutputFormat::Shell
        | OutputFormat::Csv
        | OutputFormat::Tsv
        | OutputFormat::Lua
        | OutputFormat::Xml
        | OutputFormat::Kyaml
        | OutputFormat::Toml
        | OutputFormat::Ini
        | OutputFormat::Base64
        | OutputFormat::Uri => "yml",
    }
}

/// Whether `name` already ends in an extension in the sense yq tests: a `.` followed by one or more
/// ASCII letters or digits at the very end, `\.[a-zA-Z0-9]+$` (#7028). Not `Path::extension`: a name
/// that ends in `.`, in `.a-b` or in a non-ASCII letter has none, and `x.1`, `x.tar.gz` and `x.YML` do.
fn split_exp_name_has_extension(name: &str) -> bool {
    let tail = name
        .bytes()
        .rev()
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    // A name that is all letters and digits (`x1`) has no byte before its tail.
    tail > 0
        && name
            .len()
            .checked_sub(tail + 1)
            .is_some_and(|dot| name.as_bytes()[dot] == b'.')
}

/// The path `--split-exp` writes for the expression's `name`: `name` itself when it already ends in an
/// extension, else `name.<extension of the output format>` (#7028).
fn split_exp_file_name(name: &str, format: OutputFormat) -> String {
    if split_exp_name_has_extension(name) {
        name.to_owned()
    } else {
        format!("{name}.{}", split_exp_extension(format))
    }
}

/// One step of a path into a paired `OwnedValue`/[`CommentTree`] tree, used
/// by [`enforce_anchor_soundness`] to revisit a node it decided to strip.
///
/// Borrows its key straight out of the `OwnedValue` being scanned rather
/// than owning it: the scan pushes a step for every object field it walks,
/// so an owned `String` here would be one allocation per field on every DOM
/// emit. The borrow is sound because the value tree and the `CommentTree`
/// the second pass mutates are two distinct objects (see
/// [`enforce_anchor_soundness`]'s two parameters).
#[derive(Clone, Copy)]
enum TreeStep<'a> {
    Key(&'a str),
    Index(usize),
}

/// What an anchor name stands for in [`scan_anchor_soundness`]: a value node,
/// or (#2598) a mapping key, whose value is the key's own text.
#[derive(Clone, Copy)]
enum Declared<'v> {
    Node(&'v OwnedValue),
    Key(&'v str),
}

impl Declared<'_> {
    /// Whether an alias at `value` would read back as this declaration.
    fn identical(&self, value: &OwnedValue) -> bool {
        match self {
            Self::Node(node) => node.identical(value),
            // An alias to a key reads back as the key node's own scalar, so
            // `&k 1: x` / `b: *k` is the integer `1`, not the string "1".
            Self::Key(text) => match value {
                OwnedValue::String(s) => s.as_ref() == *text,
                OwnedValue::Array(_) | OwnedValue::Object(_) => false,
                scalar => scalar.to_json() == *text,
            },
        }
    }

    /// Whether an alias used as mapping key `key` (`*a : 1`, #5469) would read back as `key`:
    /// the declaration is a scalar whose text is the key's. A container never is, since a
    /// mapping key here is always text. A key holds the anchor's source spelling, so a
    /// non-string scalar is compared as that spelling resolves (`0x10`, `~`, `True`), not as
    /// it prints.
    fn reads_as_key(&self, key: &str) -> bool {
        match self {
            Self::Node(OwnedValue::String(s)) => s.as_ref() == key,
            Self::Node(OwnedValue::Array(_) | OwnedValue::Object(_)) => false,
            Self::Node(scalar) => {
                scalar.to_json() == key
                    || resolve_plain_sourced(key, false)
                        .to_owned_value(std::borrow::Cow::Borrowed(key))
                        .identical(scalar)
            }
            Self::Key(text) => *text == key,
        }
    }
}

/// Drop every `*alias` mark this document cannot actually resolve, so the
/// YAML written out always re-reads as the same values succinctly would
/// have printed without any anchor syntax at all (#763).
///
/// A mark survives only when all three hold, checked in the emitter's own
/// traversal order:
///
/// 1. some node declares that anchor name in the output;
/// 2. it is emitted **before** this one — a `*x` above its `&x` is a
///    forward reference, which YAML forbids;
/// 3. the value there equals the value here — otherwise writing `*x` would
///    silently replace this node's real value with the anchor's.
///
/// This is deliberately a *divergence* from real `yq`, which fails all
/// three in practice: `yq 'del(.a)'` on `a: &x 1\nb: *x` prints `b: *x`
/// with no anchor left anywhere, and `yq` then rejects its own output with
/// `unknown anchor 'x' referenced` (verified against the pinned binary).
/// The rules are also the backstop for the alias *value* model: since #1351
/// a write *through* an alias (`.b.p = 9`) is redirected onto the anchor's
/// node (`jq::alias_identity`) and every alias slot follows, so the two
/// sides agree and `b: *x` survives. Wherever that redirect declines, one of
/// the rules drops the mark instead of letting `*x` discard the write: a
/// position rebound and then written through no longer equals its anchor
/// (rule 3), and an anchor deleted earlier in the pipe leaves no declaration
/// at all (rule 1) — printing `b: {p: 9}` (the value succinctly computed)
/// either way.
///
/// Anchor *declarations* are never dropped: an unreferenced `&x` is valid
/// YAML and real `yq` keeps it (`yq 'del(.b)'` still prints `a: &x 1`).
///
/// An alias used as a mapping key (`*a : 1`, #5469) is held to the same three rules, its value
/// being the key's text; one that fails them is written as that text.
fn enforce_anchor_soundness(value: &OwnedValue, comments: &mut CommentTree, sort_keys: bool) {
    // Scoped so the scan's immutable borrow of `*comments` (and the anchor
    // names `declared` keys on, which live in it) has certainly ended
    // before the second pass takes a mutable one. The flagged paths borrow
    // only from `value`, which the second pass never touches.
    let (unresolvable, unresolvable_keys) = {
        let mut declared: IndexMap<&str, Declared<'_>> = IndexMap::new();
        let mut unresolvable = Unresolvable::default();
        let mut path = Vec::new();
        scan_anchor_soundness(
            value,
            comments,
            sort_keys,
            &mut declared,
            &mut unresolvable,
            &mut path,
            0,
        );
        (unresolvable.nodes, unresolvable.keys)
    };
    for steps in &unresolvable {
        if let Some(node) = comment_tree_at_path_mut(comments, steps) {
            node.meta_mut().anchor = None;
        }
    }
    for (steps, key) in &unresolvable_keys {
        if let Some(node) = comment_tree_at_path_mut(comments, steps) {
            node.clear_key_alias(key);
        }
    }
}

/// The aliases [`scan_anchor_soundness`] found unresolvable: the path of each node whose own
/// `*name` mark fails, and (#5469) the path of each mapping holding a key that is such an alias,
/// with that key.
#[derive(Default)]
struct Unresolvable<'v> {
    nodes: Vec<Vec<TreeStep<'v>>>,
    keys: Vec<(Vec<TreeStep<'v>>, &'v str)>,
}

/// Pre-order half of [`enforce_anchor_soundness`]: record each declaration
/// as it is reached and flag every alias that fails the three rules.
///
/// Reads the tree immutably so the surviving declarations can borrow
/// straight out of `value` rather than cloning whole anchored subtrees; the
/// flagged paths are applied in a second pass. Panics past
/// `MAX_VALUE_TREE_DEPTH`, like every other walker over this pair.
fn scan_anchor_soundness<'v, 'c>(
    value: &'v OwnedValue,
    comments: &'c CommentTree,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, Declared<'v>>,
    unresolvable: &mut Unresolvable<'v>,
    path: &mut Vec<TreeStep<'v>>,
    depth: usize,
) {
    assert_value_tree_depth(depth);
    match comments.anchor_mark() {
        // A repeated name shadows the earlier one for every *later* alias,
        // matching YAML's own "most recent preceding anchor wins".
        Some(AnchorMark::Declares(name)) => {
            declared.insert(name.as_str(), Declared::Node(value));
        }
        // No such declaration yet (missing entirely, or emitted later than
        // this alias), or one whose value has since diverged from this one.
        // Spelled as a negated `matches!` rather than clippy's suggested
        // `is_none_or`, which is stable only since 1.82 and clippy's
        // `msrv` (clippy.toml) is 1.73.
        // `identical`, not `==` (#1360): jq value equality says `NaN` differs
        // from itself, so an anchored `.nan` reported a divergence that never
        // happened and lost its alias mark. It is also too loose in the other
        // direction -- `Int(1) == Float(1.0)` -- and this gate is asking
        // "would these render the same", not "are these jq-equal".
        Some(AnchorMark::Aliases(name)) if !matches!(declared.get(name.as_str()), Some(d) if d.identical(value)) =>
        {
            unresolvable.nodes.push(path.clone());
        }
        Some(AnchorMark::Aliases(_)) => {}
        None => {}
    }
    match value {
        OwnedValue::Object(fields) => {
            // Mirror the block-mapping arm's own ordering, so "emitted
            // before" here means the same thing it will at write time. The
            // flow arm doesn't sort, but a flow container's keys can only
            // have come from source order, where a declaration always
            // precedes its aliases (a forward reference is rejected at
            // index build) — so walking sorted there can only drop a mark
            // that would have been fine, never keep one that wouldn't.
            let mut keys: Vec<&String> = fields.keys().collect();
            if sort_keys {
                keys.sort();
            }
            for k in keys {
                let Some(v) = fields.get(k) else { continue };
                // #5469: a key that is an alias is written before its value, so it must
                // resolve against what came before it.
                if let Some(name) = comments.key_alias(k) {
                    if !matches!(declared.get(name), Some(d) if d.reads_as_key(k)) {
                        unresolvable.keys.push((path.clone(), k.as_str()));
                    }
                }
                // #2598: a key's `&name` is declared before its value is
                // reached, and stands for the key's own text.
                if let Some(name) = comments.key_anchor(k) {
                    declared.insert(name, Declared::Key(k.as_str()));
                }
                path.push(TreeStep::Key(k.as_str()));
                scan_anchor_soundness(
                    v,
                    comments.field(k),
                    sort_keys,
                    declared,
                    unresolvable,
                    path,
                    depth + 1,
                );
                path.pop();
            }
        }
        OwnedValue::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                path.push(TreeStep::Index(i));
                scan_anchor_soundness(
                    v,
                    comments.at_index(i),
                    sort_keys,
                    declared,
                    unresolvable,
                    path,
                    depth + 1,
                );
                path.pop();
            }
        }
        _ => {}
    }
}

/// [`comment_tree_at_path_mut`], read-only.
fn comment_tree_at_path<'t>(
    tree: &'t CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<&'t CommentTree> {
    let mut node = tree;
    for step in steps {
        node = match (node, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get(*k)?,
            (CommentTree::Array(_, items), TreeStep::Index(i)) => items.get(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// Mutable counterpart of [`CommentTree::field`]/[`CommentTree::at_index`],
/// following a whole path. `None` if any step is missing — which cannot
/// happen for a path [`scan_anchor_soundness`] just walked, but the
/// accessors have no infallible form.
fn comment_tree_at_path_mut<'t>(
    tree: &'t mut CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<&'t mut CommentTree> {
    let mut node = tree;
    for step in steps {
        node = match (node, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get_mut(*k)?,
            (CommentTree::Array(_, items), TreeStep::Index(i)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// Whether `expr` is *static navigation* — a chain of `Expr::Field`/
/// `Expr::Index` steps through `Expr::Paren`/`Expr::Optional`, e.g. `.b`,
/// `.a.b`, `.b?`, `(.b)` — and if so, the [`TreeStep`] path it names.
///
/// `.["b"]` needs no case of its own: the parser already folds a
/// constant-string index to [`Expr::Field`] (see that variant's own doc
/// comment), so it reaches the `Expr::Field` arm below like `.b` would.
/// A negative [`Expr::Index`] is deliberately excluded (`None`) — resolving
/// `.[-1]` needs the target array's length, which a purely syntactic path
/// can't supply, and this function only ever runs against a path/value pair
/// that must be statically knowable from the AST alone.
///
/// No `Expr::Identity` arm: the root node can never itself carry an
/// `Aliases` mark that survives to the emitter (a root `*name` result is
/// always resolved to its value — see `output_value`'s own note on why),
/// so treating bare `.` as an empty static path would only complicate this
/// function's callers for a case whose answer is always "no mark" anyway.
///
/// Used by [`propagate_assign_alias_marks`] (#2497) to recognise both an
/// assignment's `path` and its `value` operand as "just navigation", the
/// narrow class where copying a mark from one path to another is safe: an
/// arithmetic or other computed `value` (`.c = (.b + 1)`) returns `None`
/// here, so the pass leaves that assignment's target un-aliased — refusing
/// real yq's own data-loss bug on that shape rather than reproducing it
/// (rule 4(b), see the entry this issue adds to
/// `docs/compliance/yq/limitations.md`).
fn static_nav_steps(expr: &Expr) -> Option<Vec<TreeStep<'_>>> {
    static_nav_steps_in(expr, None)
}

/// [`static_nav_steps`], with a spelled integer key (`.m[0x1]`, `.s[01]`, #7999) resolved against
/// `doc`, the document the navigation reads: the key of its text where it indexes a mapping, the
/// slot of its value anywhere else. With no document it is the slot, the integer index the parser
/// folded such a key to before #7999, so a navigation through one is static as it always was.
fn static_nav_steps_in<'e>(expr: &'e Expr, doc: Option<&OwnedValue>) -> Option<Vec<TreeStep<'e>>> {
    let mut steps = Vec::new();
    push_static_nav_steps(expr, doc, &mut steps).then_some(steps)
}

/// The body of [`static_nav_steps_in`]: `expr`'s steps pushed onto `out`, which holds the steps
/// before it (what a spelled key is resolved under); `false` for anything else.
fn push_static_nav_steps<'e>(
    expr: &'e Expr,
    doc: Option<&OwnedValue>,
    out: &mut Vec<TreeStep<'e>>,
) -> bool {
    match expr {
        Expr::Field(name) => {
            out.push(TreeStep::Key(name.as_str()));
            true
        }
        Expr::Index { idx, .. } if *idx >= 0 => {
            out.push(TreeStep::Index(*idx as usize));
            true
        }
        // #2126: a `del()` argument keeps `.["b"]` as a bracket on its target; the same
        // navigation as `.b`.
        Expr::IndexExpr { target, .. } => {
            // `.["b"]` is a bracket on the root node (`Identity`), which has no steps of its
            // own: the bare-root case this function otherwise declines.
            if !matches!(**target, Expr::Identity) && !push_static_nav_steps(target, doc, out) {
                return false;
            }
            if let Some((_, name)) = expr.literal_bracket_key() {
                // patchcov: coverage tolerate reason="unreachable from the CLI: the parser keeps `.["b"]` as a bracket on a navigable target only inside a `del()` argument (#2126), and no caller of `static_nav_steps` is handed one (a `(A + B)["k"]` target is refused above); kept so the two spellings of a field stay one step"
                out.push(TreeStep::Key(name));
                return true;
                // patchcov: coverage end
            }
            let Some((_, idx, text)) = expr.spelled_int_bracket() else {
                return false;
            };
            let on_mapping = doc
                .and_then(|doc| owned_value_at(doc, &meta_path_of(out)))
                .is_some_and(|node| matches!(node, OwnedValue::Object(_)));
            match (on_mapping, usize::try_from(idx)) {
                (true, _) => out.push(TreeStep::Key(text)),
                (false, Ok(idx)) => out.push(TreeStep::Index(idx)),
                // A negative slot is declined, as `.[-1]` is.
                (false, Err(_)) => return false,
            }
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => push_static_nav_steps(inner, doc, out),
        Expr::Pipe(stages) => stages
            .iter()
            .all(|stage| push_static_nav_steps(stage, doc, out)),
        _ => false,
    }
}

/// Extract `expr`'s `(path, value)` pairs when its shape is a plain
/// [`Expr::Assign`] (`=`), or a [`Expr::Pipe`] containing one or more such
/// assigns applied in order (`.c = .b | .d = .c`), unwrapping
/// `Expr::Paren`/`Expr::Optional` around the whole expression or any one
/// stage.
///
/// A `Pipe` stage that is not itself a plain `=` (`Identity`, `select`,
/// `del`, `debug`, `|=`, a compound assign, ...) is skipped rather than
/// aborting the whole scan — [`propagate_assign_alias_marks`] is only ever
/// called once [`is_alias_sensitive_assign`] has already vetted `expr`'s
/// *overall* shape as path-preserving, so a pass-through stage sitting
/// between two `=` stages (`del(.z) | .c = .b`, `.c = .b | select(true)`,
/// `. | .c = .b`) is already known not to disturb any path this scan
/// cares about; only the stages this function doesn't know how to reason
/// about (a filter applied to the existing value, rather than a value
/// expression to copy) are left out. `.a |= .b`, `.a += .b`, etc. always
/// fall into that skipped category and are left for
/// `enforce_anchor_soundness` alone to settle (#2497's own scope note
/// excludes `|=`).
///
/// Returns `None` only when the *top-level* shape isn't one of
/// `Assign`/`Paren`/`Optional`/`Pipe` at all — a lone `select(...)` or
/// `del(...)` with no `=` anywhere reaches here only via a `Pipe`, since a
/// bare non-assign expression never satisfies `is_alias_sensitive_assign`'s
/// own `contains_assign` check on its own.
fn collect_assign_chain(expr: &Expr) -> Option<Vec<(&Expr, &Expr)>> {
    match expr {
        Expr::Assign { path, value } => Some(vec![(path.as_ref(), value.as_ref())]),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_assign_chain(inner),
        Expr::Pipe(stages) => {
            let mut pairs = Vec::new();
            for stage in stages {
                if let Some(stage_pairs) = collect_assign_chain(stage) {
                    pairs.extend(stage_pairs);
                }
            }
            Some(pairs)
        }
        _ => None,
    }
}

/// Propagate an alias mark through a plain assignment whose value is a
/// static read of an aliased node (#2497, split from #1351's "case 2"):
/// real `yq` prints `c: *x` for `.c = .b` when the source has `b: *x`,
/// because go-yaml's `Set` copies the RHS node's `Kind`/`Tag`/`Value`
/// wholesale, and an alias node's `Kind` says "I am an alias" — so the
/// destination becomes an alias node too. `reconcile_presentation_at_depth`
/// has no notion of a write's *source* path (it only diffs pristine vs.
/// result value shape at matching keys/indices), so a key that's brand new
/// in the result — `.c` did not exist before this write — gets
/// `CommentTree::empty()` and never had a chance to pick up `.b`'s mark on
/// its own.
///
/// Walks `expr`'s assignment stages in order, mutating `tree` — the
/// already-[`reconcile_presentation`]d tree for one result document — as it
/// goes, rather than reading a separate pristine snapshot: for every path
/// this pass hasn't touched yet, `tree` already agrees with the pristine
/// tree exactly (`reconcile_presentation_at_depth`'s "both scalars: mark
/// survives" rule), and for a path an *earlier* stage in this same chain
/// just wrote to (`.c` in `.c = .b | .d = .c`), `tree` holds the fresher
/// answer pristine never had at all. Reading `tree` uniformly is therefore
/// both simpler and gives the chain case exactly the "second stage sees the
/// first stage's mark" behaviour it needs, with no separate fallback logic.
///
/// Each target node is updated **in place** (`meta_mut().anchor = ...`),
/// never replaced wholesale — a plain assignment overwrites a go-yaml
/// node's `Value`/`Kind`/`Tag`, but its comment and style live in
/// succinctly's own side-tree, not on that node, and real yq keeps a
/// target's trailing comment across a write that turns it into an alias
/// (`c: 2 # keep` + `.c = .b` -> `c: *x # keep`, verified against the
/// pinned binary) exactly as it does for any other scalar overwrite.
///
/// The mark only ever moves the two ways a plain `=` can actually leave it:
///
/// - **Set to `Aliases(name)`** when `value` is [`static_nav_steps`] and its
///   current mark is `Aliases(name)` — copying `.b`'s alias onto `.c`.
/// - **Cleared to `None`**, but *only* if the target already carried an
///   `Aliases` mark, whenever `value` is anything else: not static
///   navigation at all (`.c = (.b + 1)`, rule 4(b) — see the entry this
///   issue adds to `docs/compliance/yq/limitations.md`), or static
///   navigation to a plain value or an anchor *declaration*
///   (`.c = .a`). A plain `=` always replaces the target's node wholesale,
///   so a stale `Aliases` mark left over from an earlier stage in the same
///   chain (`.c = .b | .c = 1`) or from the target's own pristine value
///   (`.b = 1` on `b: *x`) must not survive just because the write happens
///   to leave the value looking unchanged. A `Declares` mark is never
///   touched by this arm — `.a = 5` on `a: &x 1` keeps `&x` (the
///   declaration's own identity persists across a value-only overwrite,
///   matching real yq) — only `Aliases` is ever this pass's to clear.
///
/// [`enforce_anchor_soundness`], run after this pass, is what decides
/// whether a surviving `Aliases` mark is actually safe to keep: writing an
/// alias *onto* the very node that declares its own anchor destroys the
/// only remaining declaration, so `.a = .b` on `a: &x 1\nb: *x` comes out
/// of this pass with both `.a` and `.b` marked `Aliases(x)` and no
/// `Declares` left anywhere — `enforce_anchor_soundness` then drops both
/// (rule 4(a), `a: 1` / `b: 1`, recorded in
/// `docs/compliance/yq/limitations.md` next to the `del(.a)` example).
fn propagate_assign_alias_marks(
    expr: &Expr,
    value: &OwnedValue,
    pristine: Option<(&OwnedValue, &CommentTree)>,
    tree: &mut CommentTree,
) {
    if let Some((op, path_expr, value_expr)) = lone_compound_assign(expr) {
        if let Some((pristine_value, pristine_tree)) = pristine {
            propagate_compound_alias_mark(
                op,
                path_expr,
                value_expr,
                pristine_value,
                pristine_tree,
                tree,
            );
        }
        return;
    }
    let pristine = pristine.map(|(_, tree)| tree);
    let Some(stages) = collect_assign_chain(expr) else {
        return;
    };
    // A negative index (`.a[-1] = .a[0]`) counts from the end of an array a write to an existing
    // element leaves as long as it was, so a lone plain assignment resolves it against the
    // finished value. With more stages a later write may have grown the array (#5407).
    // A spelled key (#7999) names a field or a slot by the kind of node it indexes, which a later
    // write rarely changes, so it is resolved against the finished value in every stage.
    let resolve = stages.len() == 1 && is_plain_assign_chain(expr);
    for (stage, (path_expr, value_expr)) in stages.into_iter().enumerate() {
        let resolved = if resolve {
            resolve_static_steps(path_expr, value, false)
        } else {
            resolve_spelled_brackets(path_expr, value, false)
        };
        let path_expr = resolved.as_ref().unwrap_or(path_expr);
        let Some(targets) = static_nav_targets(path_expr, false) else {
            continue;
        };
        // The source is read before any target is written: `(.c, .d) = .c` must copy the
        // mark `.c` held going in. A negative index counts from the end of the node's array
        // (#2505), which only the tree can say, so the source walks the tree rather than a
        // path ([`static_nav_steps`] declines `.[-1]`).
        // The first stage reads the document as it came in, so a target that replaces the node
        // it reads (`.b = [.b]`) still finds the source's mark there (#6716); a later stage
        // reads what an earlier one wrote.
        let reading: &CommentTree = match (stage, pristine) {
            (0, Some(pristine)) => pristine,
            _ => tree,
        };
        let source = last_read_node(reading, value_expr)
            .filter(|node| contains_alias_mark(node))
            .cloned();
        // A construction of static reads (`.c = [.b]`, `.c = {"z": .b}`) is a node of its own whose
        // children are copies of the nodes it reads, so each alias among them stays one at its
        // slot (#5249). The slots are read before any target is written, like the source above.
        let slots: Option<Vec<(Vec<TreeStep<'_>>, CommentTree)>> =
            construction_alias_slots(reading, value_expr).map(|found| {
                found
                    .into_iter()
                    .map(|(steps, node)| (steps, node.clone()))
                    .collect()
            });
        if let Some(slots) = slots {
            for path_steps in &targets {
                if let Some(node) = comment_tree_at_path_mut(tree, path_steps) {
                    clear_alias_marks(node);
                }
                for (rel, src) in &slots {
                    let full: Vec<TreeStep<'_>> =
                        path_steps.iter().chain(rel.iter()).copied().collect();
                    if let Some(node) = comment_tree_at_path_or_create_mut(tree, &full) {
                        clear_alias_marks(node);
                        if src.alias_name().is_some() {
                            node.meta_mut().anchor = src.anchor_mark().cloned();
                        }
                        copy_alias_marks(src, node);
                    }
                }
            }
            continue;
        }
        let targets_len = targets.len();
        for path_steps in targets {
            match &source {
                // The source node is an alias itself: the target becomes one too, created if
                // the write made it under a parent the tree has no node for (`.c.d = .b`, #2505).
                Some(src) if src.alias_name().is_some() => {
                    if let Some(node) = comment_tree_at_path_or_create_mut(tree, &path_steps) {
                        node.meta_mut().anchor = src.anchor_mark().cloned();
                    }
                }
                // A container holding aliases is copied whole by go-yaml's `Set`, so each
                // alias inside it stays one in the copy (`.c = .b` on `b: [*x]`, #2505).
                Some(src) => {
                    if let Some(node) = comment_tree_at_path_or_create_mut(tree, &path_steps) {
                        clear_alias_marks(node);
                        copy_alias_marks(src, node);
                    }
                }
                // A stale mark on the target goes when the write replaced its value. Only for
                // a lone target: a source that is absent writes nothing in yq, so a comma's
                // branches would lose a mark yq keeps (`(.c, .d) = .z` on `c: *x`), the flaw
                // the lone target already has and this pass does not widen.
                None if targets_len == 1 => {
                    if let Some(node) = comment_tree_at_path_mut(tree, &path_steps) {
                        if matches!(node.anchor_mark(), Some(AnchorMark::Aliases(_))) {
                            node.meta_mut().anchor = None;
                        }
                    }
                }
                None => {}
            }
        }
    }
}

/// `expr` as a single `+=` or `-=` (the two compound assignments that put a node in a target
/// yq has no value in, #5249), through parentheses.
fn lone_compound_assign(expr: &Expr) -> Option<(&AssignOp, &Expr, &Expr)> {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => lone_compound_assign(inner),
        Expr::CompoundAssign { op, path, value } if matches!(op, AssignOp::Add | AssignOp::Sub) => {
            Some((op, path, value))
        }
        _ => None,
    }
}

/// yq's `+=`/`-=` of a scalar alias read: into a target that is `null` or absent the result is
/// the source node itself (`.c += .b` over `b: *x` is `c: *x`), and `+=` onto a sequence appends
/// it as an element (`c: [1, *x]`). Any other target computes a value, which carries no alias
/// (#5249). The source and the target are read from the document as it came in.
fn propagate_compound_alias_mark(
    op: &AssignOp,
    path_expr: &Expr,
    value_expr: &Expr,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    // A spelled key (#7999) is the field or the slot the document has there.
    let resolved_path = resolve_spelled_brackets(path_expr, pristine_value, false);
    let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
    let resolved_value = resolve_spelled_brackets(value_expr, pristine_value, false);
    let value_expr = resolved_value.as_ref().unwrap_or(value_expr);
    let Some(mut targets) = static_nav_targets(path_expr, false) else {
        return;
    };
    let (Some(target), None) = (targets.pop(), targets.pop()) else {
        return;
    };
    let Some(source) = nav_node(pristine, value_expr).filter(|node| node.alias_name().is_some())
    else {
        return;
    };
    // The alias must stand for a scalar: a sequence source concatenates in jq's model.
    let Some(read) = static_nav_steps(value_expr)
        .and_then(|steps| owned_value_at(pristine_value, &meta_path_of(&steps)))
    else {
        return;
    };
    if matches!(read, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        return;
    }
    let held = owned_value_at(pristine_value, &meta_path_of(&target));
    let mut at = target.clone();
    match (held, op) {
        (None | Some(OwnedValue::Null), _) => {}
        (Some(OwnedValue::Array(items)), AssignOp::Add) => at.push(TreeStep::Index(items.len())),
        _ => return,
    }
    if let Some(node) = comment_tree_at_path_or_create_mut(tree, &at) {
        node.meta_mut().anchor = source.anchor_mark().cloned();
    }
}

/// The node an assignment's right side leaves in its target, when it is static navigation or a
/// comma of it: a target takes each result in turn, so the last member that names a node wins
/// and one that names none (a key the tree lacks) is skipped (`.c = (.a, .b)` keeps `.b`'s alias,
/// #5249). `None` for a comma with a member that is not static navigation.
fn last_read_node<'t>(node: &'t CommentTree, expr: &Expr) -> Option<&'t CommentTree> {
    match expr {
        Expr::Paren(inner) => last_read_node(node, inner),
        Expr::Comma(items) => items.iter().rev().find_map(|item| {
            match last_read_node(node, item) {
                Some(found) => Some(Some(found)),
                // An absent static read yields nothing; anything else is not known.
                None if is_static_read(item) => None,
                None => Some(None),
            }
        })?,
        _ => nav_node(node, expr),
    }
}

/// Whether `expr` is static navigation, or a comma or parenthesis of it.
fn is_static_read(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_static_read(inner),
        Expr::Comma(items) => items.iter().all(is_static_read),
        // `nav_node` also reads a negative index, which `static_nav_steps` declines, and a spelled
        // integer key, which only the node can name (#7999).
        Expr::Index { .. } => true,
        _ => match expr.spelled_int_bracket() {
            Some((target, ..)) => matches!(target, Expr::Identity) || is_static_read(target),
            None => static_nav_steps(expr).is_some(),
        },
    }
}

/// The node `expr` reads from `node` when `expr` is static navigation, like [`static_nav_steps`]
/// but walking the comment tree itself so a negative index can count from the end of the array
/// it lands on (`.b[-1]`, #2505).
fn nav_node<'t>(node: &'t CommentTree, expr: &Expr) -> Option<&'t CommentTree> {
    match expr {
        Expr::Field(name) => match node {
            CommentTree::Object(_, fields, _) => fields.get(name.as_str()),
            _ => None,
        },
        Expr::Index { idx, .. } => match node {
            CommentTree::Array(_, items) => {
                let i = match usize::try_from(*idx) {
                    Ok(i) => i,
                    Err(_) => items
                        .len()
                        .checked_sub(usize::try_from(idx.unsigned_abs()).ok()?)?,
                };
                items.get(i)
            }
            _ => None,
        },
        Expr::IndexExpr { .. } => {
            // #7999: a spelled integer key is the field of its text on a mapping and the index of
            // its value on a sequence.
            let (target, name, idx) = match expr.literal_bracket_key() {
                Some((target, name)) => (target, name, None),
                None => {
                    let (target, idx, text) = expr.spelled_int_bracket()?;
                    (target, text, Some(idx))
                }
            };
            let base = if matches!(target, Expr::Identity) {
                node
            } else {
                nav_node(node, target)?
            };
            match (base, idx) {
                (CommentTree::Object(_, fields, _), _) => fields.get(name),
                (CommentTree::Array(..), Some(idx)) => nav_node(base, &Expr::index(idx)),
                _ => None,
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => nav_node(node, inner),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(node, |current, stage| nav_node(current, stage)),
        _ => None,
    }
}

/// The slots of a construction (`[.b, .c]`, `{"z": .b}`, nested) that hold a node with an alias
/// mark in `tree`: each slot's steps under the constructed value and the node it reads (#5249).
/// `None` when `expr` is not a construction, or when a member could yield a number of outputs the
/// slot index cannot be known for (`[.b[]]`, a dynamic key, a read of a key the tree lacks); a
/// literal fills a slot but carries no mark.
fn construction_alias_slots<'t, 'e>(
    tree: &'t CommentTree,
    expr: &'e Expr,
) -> Option<Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>> {
    fn member<'t, 'e>(
        tree: &'t CommentTree,
        expr: &'e Expr,
        prefix: &[TreeStep<'e>],
        out: &mut Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>,
    ) -> Option<()> {
        match expr {
            Expr::Paren(inner) => member(tree, inner, prefix, out),
            Expr::Array(_) | Expr::Object(_) => {
                out.extend(construction_alias_slots_under(tree, expr, prefix)?);
                Some(())
            }
            Expr::Literal(_) => Some(()),
            _ => {
                if let Some(src) = nav_node(tree, expr) {
                    if contains_alias_mark(src) {
                        out.push((prefix.to_vec(), src));
                    }
                    Some(())
                } else {
                    // An absent key read is empty in yq (`[.nope, .b]` has one element), so a
                    // member the tree cannot find shifts every slot after it: not known.
                    None
                }
            }
        }
    }
    fn construction_alias_slots_under<'t, 'e>(
        tree: &'t CommentTree,
        expr: &'e Expr,
        prefix: &[TreeStep<'e>],
    ) -> Option<Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>> {
        let mut out = Vec::new();
        match expr {
            Expr::Paren(inner) => return construction_alias_slots_under(tree, inner, prefix),
            Expr::Array(inner) => {
                let items: &[Expr] = match &**inner {
                    Expr::Comma(items) => items,
                    one => std::slice::from_ref(one),
                };
                for (i, item) in items.iter().enumerate() {
                    let mut at = prefix.to_vec();
                    at.push(TreeStep::Index(i));
                    member(tree, item, &at, &mut out)?;
                }
            }
            Expr::Object(entries) => {
                for entry in entries {
                    let ObjectKey::Literal(key) = &entry.key else {
                        return None;
                    };
                    let mut at = prefix.to_vec();
                    at.push(TreeStep::Key(key.as_str()));
                    member(tree, &entry.value, &at, &mut out)?;
                }
            }
            _ => return None,
        }
        Some(out)
    }
    construction_alias_slots_under(tree, expr, &[])
}

/// [`static_nav_steps`] for an assignment's target, which may also be a comma of such paths
/// (`(.c, .d) = .b`, #2505): every branch names a node the write sets. For the comment and quoting
/// copy (`for_copy`), a literal branch names no path and is passed over, as yq's write passes over
/// it (`(.c, 1) = .b` sets `.c` alone, #8071); the alias passes take no such comma.
fn static_nav_targets(expr: &Expr, for_copy: bool) -> Option<Vec<Vec<TreeStep<'_>>>> {
    match expr {
        Expr::Comma(items) => {
            let mut targets = Vec::with_capacity(items.len());
            for item in items {
                if !(for_copy && matches!(item, Expr::Literal(_))) {
                    targets.extend(static_nav_targets(item, for_copy)?);
                }
            }
            Some(targets)
        }
        Expr::Paren(inner) => static_nav_targets(inner, for_copy),
        _ => static_nav_steps(expr).map(|steps| vec![steps]),
    }
}

/// Whether `node` or anything under it is an `*alias` reference.
fn contains_alias_mark(node: &CommentTree) -> bool {
    node.alias_name().is_some()
        || match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(contains_alias_mark),
            CommentTree::Object(_, fields, _) => fields.values().any(contains_alias_mark),
        }
}

/// Drop every `*alias` mark at or under `node`: the value a plain `=` replaced no longer holds
/// the node those marks named.
fn clear_alias_marks(node: &mut CommentTree) {
    if node.alias_name().is_some() {
        node.meta_mut().anchor = None;
    }
    match node {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(clear_alias_marks),
        CommentTree::Object(_, fields, _) => fields.values_mut().for_each(clear_alias_marks),
    }
}

/// Copy each `*alias` mark under `src` onto the node at the same position under `dst`, growing
/// `dst` where the write left it without one. Marks only: the copy's comments and styles stay
/// whatever the reconciled tree gave it.
fn copy_alias_marks(src: &CommentTree, dst: &mut CommentTree) {
    if src.alias_name().is_some() {
        dst.meta_mut().anchor = src.anchor_mark().cloned();
    }
    match src {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => {
            for (i, item) in items.iter().enumerate() {
                if contains_alias_mark(item) {
                    if let Some(child) =
                        comment_tree_at_path_or_create_mut(dst, &[TreeStep::Index(i)])
                    {
                        copy_alias_marks(item, child);
                    }
                }
            }
        }
        CommentTree::Object(_, fields, _) => {
            for (key, field) in fields.iter() {
                if contains_alias_mark(field) {
                    if let Some(child) =
                        comment_tree_at_path_or_create_mut(dst, &[TreeStep::Key(key.as_str())])
                    {
                        copy_alias_marks(field, child);
                    }
                }
            }
        }
    }
}

/// `expr` with the value operand of its first plain assignment replaced by the static read of
/// the node it evaluates to, when it is a computed expression that still names one existing node
/// (#5249): `.c = (.b // 0)` and `.c = (.a | select(true))` hand `=` the node `.b`/`.a` itself, so
/// yq copies its tag, quoting, comment and alias as it does for `.c = .b`, where the value alone
/// would be written plain.
///
/// Only the first assignment of a pipe, which reads the document as it came in: a later stage
/// reads what an earlier one wrote. `None` when there is nothing to resolve, which is also the
/// answer for an operand that is already a static read, for a construction (`[.b]`, a node of its
/// own), for several results or several paths, and for a path that does not hold the value the
/// operand evaluates to.
fn resolve_computed_assign_value(expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    match expr {
        Expr::Assign { path, value } => {
            if static_nav_steps(value).is_some() || !may_name_a_node(value) {
                return None;
            }
            let read = static_read_of(value, root)?;
            Some(Expr::Assign {
                path: path.clone(),
                value: Box::new(read),
            })
        }
        Expr::Paren(inner) => resolve_computed_assign_value(inner, root).map(Expr::paren),
        Expr::Pipe(stages) => {
            let resolved = resolve_computed_assign_value(stages.first()?, root)?;
            let mut stages = stages.to_vec();
            stages[0] = resolved;
            Some(Expr::pipe(stages))
        }
        _ => None,
    }
}

/// Whether `value` can be a read of a node at all: a literal, a construction, arithmetic and a
/// comma are values of their own or several, so they skip the two evaluations
/// [`static_read_of`] costs.
fn may_name_a_node(value: &Expr) -> bool {
    match value {
        Expr::Paren(inner) => may_name_a_node(inner),
        Expr::Literal(_)
        | Expr::Array(_)
        | Expr::Object(_)
        | Expr::Arithmetic { .. }
        | Expr::Comma(_)
        | Expr::Identity => false,
        _ => true,
    }
}

/// The static navigation to the one node `value_expr` evaluates to over `root`, or `None`.
fn static_read_of(value_expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    let asked = Expr::Builtin(Builtin::Path(Box::new(value_expr.clone())));
    let paths = evaluate_input_quiet(root, &asked)?;
    let [path] = paths.as_slice() else {
        return None;
    };
    let steps = meta_path_from_value(path, root)?;
    if steps.is_empty() {
        return None;
    }
    // The operand must give that node's own value, not a value computed beside it.
    let node = owned_value_at(root, &steps)?;
    let values = evaluate_input_quiet(root, value_expr)?;
    if values.as_slice() != std::slice::from_ref(node) {
        return None;
    }
    let navigation = steps
        .into_iter()
        .map(|step| match step {
            MetaPathStep::Key(key) => Expr::Field(key),
            MetaPathStep::Index(idx) => Expr::Index {
                idx: idx as i64,
                key: None,
            },
        })
        .collect::<Vec<_>>();
    Some(if navigation.len() == 1 {
        navigation.into_iter().next()?
    } else {
        Expr::pipe(navigation)
    })
}

/// Copy the source node's trailing comment and flow style through a plain assignment whose
/// value is a static read of it (#5249, the comment and flow-style rows of #2505): `.c = .b` on
/// `b: [*x] # t` writes `c: [*x] # t`, because go-yaml's `Set` copies the whole source node, so
/// the comments and flow style under it ride along with the value.
///
/// What yq copies is decided per slot, each captured against the pinned binary:
///
/// - **The trailing comment** is the source's whenever the source has one (`.c = .b` over
///   `c: 3 # cc` is `c: 2 # bc`) and the target's own otherwise (`b: 2` over `c: 3 # cc` is
///   `c: 2 # cc`).
/// - **Everything under the node** (an item's or a field's comment and style, a key's comment)
///   is the source's, because the target takes the source's content wholesale.
/// - **The node's own style** is flow when either node is flow, and otherwise the source's
///   unless the target already is a non-empty container of the same kind, which keeps the style
///   it had. So `b: [1]` over a block `c: [9]` is `c: [1]`, a block `b` over a non-empty flow
///   `c` stays flow, and a block `b` over an empty or scalar `c` is block.
///
/// A scalar's quoting and an explicit tag, and a container's tag, are copied by
/// [`copied_scalar_presentation`] and [`copied_container_tag`] (#5257).
///
/// Not copied here: the node's own head and foot lines, and an anchor declaration, which the
/// target never takes ([`propagate_assign_alias_marks`] owns every alias mark, so the copy
/// carries none).
///
/// The copy is made only when the finished value at the target equals the value at the source:
/// a source a later stage rewrites (`.c = .b | .b = 5`) has presentation that no longer
/// describes the target, and a shape-parallel clone of it would not line up with the value. The
/// same holds for a target a later stage edits (`.c = .b | .c[0].a = 2`), where yq still carries
/// the comment and style and this prints plain.
fn propagate_assign_copied_presentation(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    // Every step below reads from and writes to the document root, as in
    // [`propagate_assign_spellings`].
    if !is_plain_assign_chain(expr) {
        return;
    }
    // A plain assign chain always collects.
    let stages = collect_assign_chain(expr).unwrap_or_default();
    let lone = stages.len() == 1;
    for (stage, (path_expr, value_expr)) in stages.into_iter().enumerate() {
        // A negative index (`.a[-1] = .a[0]`) names the node counted from the end of the array
        // as the write found it, which only the first stage's pristine document says; a later
        // stage may have changed the length (#5407).
        let resolved_path = (stage == 0)
            .then(|| resolve_static_steps(path_expr, pristine_value, true))
            .flatten();
        let resolved_value = (stage == 0)
            .then(|| resolve_static_steps(value_expr, pristine_value, true))
            .flatten();
        let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
        let value_expr = resolved_value.as_ref().unwrap_or(value_expr);
        let Some(targets) = static_nav_targets(path_expr, true) else {
            continue;
        };
        let Some(reads) = copied_reads(value_expr, lone, &targets) else {
            continue;
        };
        // Each read in turn, skipping one the document lacks, as yq writes each result of the
        // right side over the last (`.c = (.a, .nope)` is `.a`'s node).
        // Read before any target is written, as `(.c, .d) = .c` must copy what `.c` held going in.
        // A read the tree has no node for leaves the copy unknown.
        let sources: Option<Vec<(CommentTree, &OwnedValue)>> = reads
            .iter()
            .filter_map(|steps| {
                let read = owned_value_at(value, &meta_path_of(steps))?;
                Some(comment_tree_at_path_mut(tree, steps).map(|node| (node.clone(), read)))
            })
            .collect();
        let Some(sources) = sources else {
            continue;
        };
        let Some(&(_, read)) = sources.last() else {
            continue;
        };
        // Only the targets that still hold what was read take a copy, so a stage that copies
        // nothing clones nothing.
        let targets: Vec<_> = targets
            .into_iter()
            .filter(|steps| owned_value_at(value, &meta_path_of(steps)) == Some(read))
            .collect();
        for path_steps in targets {
            if let Some(target) = comment_tree_at_path_or_create_mut(tree, &path_steps) {
                // What the target was before the write decides it, not the tree, which the write
                // has already grown to the new value's shape. An alias target is no container of
                // its own kind: the write turns it into one.
                let old = comment_tree_at_path(pristine, &path_steps)
                    .zip(owned_value_at(pristine_value, &meta_path_of(&path_steps)));
                let mut copied: Option<(CommentTree, &OwnedValue)> = None;
                for (source, read) in &sources {
                    let (meta, old) = match &copied {
                        None => (target.meta().clone(), old),
                        Some((node, held)) => (node.meta().clone(), Some((node, *held))),
                    };
                    copied = Some((copied_node(meta, source, read, old), *read));
                }
                if let Some((copy, _)) = copied {
                    *target = copy;
                }
            } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#5249)"
        }
    }
}

/// The reads a plain assignment's right side copies into its targets, in the order yq writes
/// them: the one static read, or, in a lone assignment, a comma of them (`.c = (.a, .b)`, #8071)
/// that reads no node a target writes, so every read is the node as the document had it.
fn copied_reads<'e>(
    value_expr: &'e Expr,
    lone: bool,
    targets: &[Vec<TreeStep<'_>>],
) -> Option<Vec<Vec<TreeStep<'e>>>> {
    if let Some(steps) = static_nav_steps(value_expr) {
        return Some(vec![steps]);
    }
    if !lone || jq::walk::any_subexpr(value_expr, &mut |e| matches!(e, Expr::Literal(_))) {
        return None;
    }
    let reads = static_nav_targets(value_expr, true)?;
    let overlaps = |a: &[MetaPathStep], b: &[MetaPathStep]| a.starts_with(b) || b.starts_with(a);
    let written: Vec<_> = targets.iter().map(|steps| meta_path_of(steps)).collect();
    reads
        .iter()
        .all(|read| {
            let read = meta_path_of(read);
            written.iter().all(|target| !overlaps(&read, target))
        })
        .then_some(reads)
}

/// The node a plain assignment leaves at a target from a copy of `source`, the node that reads as
/// `read` (#5249, #5257): `meta` is the target's own as the write found it, and `old` the target's
/// node and value before the write, if it had one.
fn copied_node(
    target_meta: NodeMeta,
    source: &CommentTree,
    read: &OwnedValue,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> CommentTree {
    let mut copy = source.clone();
    strip_anchor_marks(&mut copy);
    let mut meta = target_meta;
    if source.meta().comment.is_some() {
        meta.comment.clone_from(&source.meta().comment);
    }
    if matches!(copy, CommentTree::Leaf(_)) {
        meta = copied_scalar_presentation(meta, source, read, old);
    } else {
        if copied_container_takes_style(&copy, source, old.map(|(tree, _)| tree)) {
            meta.style = source.meta().style;
            meta = copied_container_tag(meta, source, old);
        }
        // The target's own same-line comment stays beside a copy written on that line, as it
        // does beside a scalar (`c: [1] # tc`), unless the source brings its own.
        if meta.comment.is_none() && meta.style == "flow" {
            meta.comment = old
                .map(|(tree, _)| tree)
                .filter(|tree| matches!(tree, CommentTree::Leaf(_)) || tree.style() == "flow")
                .and_then(|tree| tree.meta().comment.clone());
        }
    }
    *copy.meta_mut() = meta;
    copy
}

/// `expr` with the steps of its static navigation that only `root` can name resolved: each spelled
/// integer key ([`resolve_spelled_brackets`], #7999) and then each negative array index
/// ([`resolve_negative_indices`], #5407). `None` when it names neither.
fn resolve_static_steps(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
    let spelled = resolve_spelled_brackets(expr, root, for_copy);
    let named = spelled.as_ref().unwrap_or(expr);
    resolve_negative_indices(named, root).or(spelled)
}

/// `expr` with each spelled integer key of its static navigation (`.m[0x1]`, `.s[01]`, #7999)
/// replaced by the step it names in `root`, as the evaluator reads it: the field of its text on a
/// mapping, the index of its value anywhere else. For the comment and quoting copy (`for_copy`,
/// #8071) a plain index on a mapping (`.m[1]`) names the field of its text the same way, and a
/// comma may nest or hold a branch with no spelled key; the alias passes resolve only a flat comma
/// of spelled navigation, as before #8071. `None` when it holds none, or one is reached
/// through a step this walk does not follow (only fields, indexes and pipes, parentheses and a
/// comma of them are), which [`static_nav_steps`] then reads as the index of its value.
fn resolve_spelled_brackets(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
    /// `expr` rewritten, and the node it lands on (`None` past the document).
    fn walk<'v>(
        expr: &Expr,
        node: Option<&'v OwnedValue>,
        for_copy: bool,
    ) -> Option<(Expr, Option<&'v OwnedValue>)> {
        let child = |step: &Expr, node: Option<&'v OwnedValue>| match (step, node) {
            (Expr::Field(name), Some(OwnedValue::Object(fields))) => fields.get(name.as_str()),
            (Expr::Index { idx, .. }, Some(OwnedValue::Array(items))) => {
                items.get(resolved_index(*idx, items.len())?)
            }
            _ => None,
        };
        match expr {
            Expr::Identity => Some((Expr::Identity, node)),
            // An index on a mapping is the key of its text, as a spelled key is (`.m[1]`, #8071).
            Expr::Index { idx, key: None }
                if for_copy && *idx >= 0 && matches!(node, Some(OwnedValue::Object(_))) =>
            {
                let step = Expr::Field(idx.to_string());
                let next = child(&step, node);
                Some((step, next))
            }
            Expr::Field(_) | Expr::Index { .. } => Some((expr.clone(), child(expr, node))),
            Expr::Paren(inner) => walk(inner, node, for_copy).map(|(e, at)| (Expr::paren(e), at)),
            Expr::Pipe(stages) => {
                let mut out = Vec::with_capacity(stages.len());
                let mut at = node;
                for stage in stages {
                    let (e, next) = walk(stage, at, for_copy)?;
                    out.push(e);
                    at = next;
                }
                Some((Expr::pipe(out), at))
            }
            Expr::IndexExpr { .. } => {
                let (target, idx, text) = expr.spelled_int_bracket()?;
                let (target, at) = walk(target, node, for_copy)?;
                let step = match at {
                    Some(OwnedValue::Object(_)) => Expr::Field(text.to_string()),
                    _ => Expr::index(idx),
                };
                let next = child(&step, at);
                let resolved = if matches!(target, Expr::Identity) {
                    step
                } else {
                    Expr::pipe(vec![target, step])
                };
                Some((resolved, next))
            }
            _ => None,
        }
    }
    /// `expr` resolved when it is a comma of navigation, parenthesized or not and nested or not: a
    /// comma has no one node to continue from, so it is only taken whole, at the top
    /// (`(.m[0x1], (.m[01], .m[1])) = ...`). A branch with no spelled key is kept as it is written
    /// (`(.m[0x1], 1) = ...`, #8071): what it names is judged where it is read. Both only for the
    /// copy; otherwise every branch is walked, so a nested comma or a literal leaves it unresolved.
    fn top(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
        match expr {
            Expr::Paren(inner) if matches!(**inner, Expr::Comma(_) | Expr::Paren(_)) => {
                top(inner, root, for_copy).map(Expr::paren)
            }
            Expr::Comma(items) => {
                let resolved = items
                    .iter()
                    .map(|item| match (for_copy, has_spelled(item, for_copy)) {
                        (true, true) => top(item, root, for_copy),
                        (true, false) => Some(item.clone()),
                        (false, _) => walk(item, Some(root), for_copy).map(|(e, _)| e),
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Expr::Comma(resolved))
            }
            _ => walk(expr, Some(root), for_copy).map(|(e, _)| e),
        }
    }
    fn has_spelled(expr: &Expr, for_copy: bool) -> bool {
        jq::walk::any_subexpr(expr, &mut |e| {
            e.spelled_int_bracket().is_some()
                || (for_copy && matches!(e, Expr::Index { idx, key: None } if *idx >= 0))
        })
    }
    if !has_spelled(expr, for_copy) {
        return None;
    }
    top(expr, root, for_copy)
}

/// `expr` with each negative array index of its static navigation counted from the end of the
/// array in `root`, or `None` when it names none or one cannot be resolved (#5407).
///
/// Only a chain of fields and indices is read (`.a[-1]`, `.a.b[-2]`, a comma or parenthesis of
/// them); anything else stops the walk, and a negative index past it stays negative, which
/// [`static_nav_steps`] then declines.
fn resolve_negative_indices(expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    match expr {
        Expr::Paren(inner) => {
            resolve_negative_indices(inner, root).map(|e| Expr::Paren(Box::new(e)))
        }
        Expr::Comma(items) => {
            let resolved: Vec<Option<Expr>> = items
                .iter()
                .map(|item| resolve_negative_indices(item, root))
                .collect();
            resolved.iter().any(Option::is_some).then(|| {
                Expr::Comma(
                    items
                        .iter()
                        .zip(resolved)
                        .map(|(item, new)| new.unwrap_or_else(|| item.clone()))
                        .collect(),
                )
            })
        }
        Expr::Pipe(stages) => {
            let mut current = Some(root);
            let mut changed = false;
            let mut out = Vec::with_capacity(stages.len());
            for stage in stages {
                match stage {
                    Expr::Field(name) => {
                        current = match current {
                            Some(OwnedValue::Object(map)) => map.get(name.as_str()),
                            _ => None,
                        };
                        out.push(stage.clone());
                    }
                    Expr::Index { idx, .. } => {
                        let array = match current {
                            Some(OwnedValue::Array(items)) => Some(items),
                            _ => None,
                        };
                        if *idx < 0 {
                            let len = i64::try_from(array?.len()).ok()?;
                            let resolved = len.checked_add(*idx).filter(|i| *i >= 0)?;
                            out.push(Expr::Index {
                                idx: resolved,
                                key: None,
                            });
                            current =
                                array.and_then(|items| items.get(usize::try_from(resolved).ok()?));
                            changed = true;
                        } else {
                            current =
                                array.and_then(|items| items.get(usize::try_from(*idx).ok()?));
                            out.push(stage.clone());
                        }
                    }
                    other => {
                        current = None;
                        out.push(other.clone());
                    }
                }
            }
            changed.then(|| Expr::Pipe(out.into()))
        }
        _ => None,
    }
}

/// What a scalar copied by a plain assignment takes of the source's quoting and explicit tag
/// (#5257), given the target as it was before the write. `meta` is the target's meta as the
/// write left it (its own comment, and the quoting and tag it kept).
///
/// go-yaml's `Set` takes the source's style when the target is new, is not a scalar, is written
/// plain with no tag, or changes type (`str` to `int`), and otherwise keeps its own, so
/// `.c = .b` over `c: "old"` stays double-quoted whatever `b` was and over `c: old` becomes
/// `b`'s `'q'`. The tag is the source's, except that a custom tag on the target stays
/// (`!foo old` takes `b: x` as `!foo x`). A custom tag does not count towards the type: it is
/// the type of the text, as for an untagged scalar.
fn copied_scalar_presentation(
    meta: NodeMeta,
    source: &CommentTree,
    read: &OwnedValue,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> NodeMeta {
    fn scalar_type<'a>(tree: &'a CommentTree, value: &OwnedValue) -> &'a str {
        match tree.meta().tag() {
            Some(tag) if !is_custom_tag(tag) => tag,
            _ => core_tag_of(value),
        }
    }
    let old_scalar = old.filter(|(tree, value)| {
        matches!(tree, CommentTree::Leaf(_))
            && !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
    });
    let takes_style = match old_scalar {
        None => true,
        Some((tree, value)) => {
            (tree.meta().style.is_empty() && tree.meta().tag().is_none())
                || scalar_type(tree, value) != scalar_type(source, read)
        }
    };
    let old_custom_tag = old_custom_tag(old).map(str::to_string);
    let meta = if takes_style {
        meta.with_style(source.meta().style)
    } else {
        meta
    };
    match (old_custom_tag, source.meta().tag()) {
        (Some(tag), _) => meta.with_tag(Some(tag)),
        // A custom tag is the source's whatever the quoting does; a core one only rides along
        // with the style that spells it.
        (None, Some(tag)) if is_custom_tag(tag) => meta.with_tag(Some(tag.to_string())),
        (None, tag) if takes_style => meta.with_tag(tag.map(str::to_string)),
        (None, _) => meta,
    }
}

/// A custom tag on the target node as it was before the write, which a copy leaves in place.
fn old_custom_tag<'a>(old: Option<(&'a CommentTree, &OwnedValue)>) -> Option<&'a str> {
    old.and_then(|(tree, _)| tree.meta().tag())
        .filter(|tag| is_custom_tag(tag))
}

/// Whether a container copied by a plain assignment takes the source's style and tag, as opposed
/// to keeping the target's own (#5257). Same rule as for a scalar: the source's when the target
/// is new, an alias, empty, of another kind or of another type (a tag names a container's type),
/// or is block-styled with no tag; so a flow `[1]` over a plain block `c` is flow, over
/// `c: !!seq` with its block layout it is block, and over a flow `c` it is flow.
fn copied_container_takes_style(
    copy: &CommentTree,
    source: &CommentTree,
    old: Option<&CommentTree>,
) -> bool {
    // A `Silent` tree never reaches a plain assignment's copy: the snapshot is not collapsed
    // for one (`assign_reads_tree_by_shape`).
    let kind = match copy {
        CommentTree::Array(..) => "!!seq",
        CommentTree::Object(..) => "!!map",
        CommentTree::Leaf(_) | CommentTree::Silent(_) => return false,
    };
    let non_empty_of_kind = |old: &CommentTree| match (old, copy) {
        (CommentTree::Array(_, items), CommentTree::Array(..)) => !items.is_empty(),
        (CommentTree::Object(_, fields, _), CommentTree::Object(..)) => !fields.is_empty(),
        _ => false,
    };
    match old {
        Some(old) if old.alias_name().is_none() && non_empty_of_kind(old) => {
            old.meta().tag().unwrap_or(kind) != source.meta().tag().unwrap_or(kind)
                || (old.meta().style.is_empty() && old.meta().tag().is_none())
        }
        _ => true,
    }
}

/// The tag a container copied by a plain assignment takes (#5257): the source's, unless the
/// target already carried a custom tag, which stays (`c: !bar [9]` takes `b: [1]` as `!bar [1]`).
fn copied_container_tag(
    meta: NodeMeta,
    source: &CommentTree,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> NodeMeta {
    let tag = old_custom_tag(old).or_else(|| source.meta().tag());
    meta.with_tag(tag.map(str::to_string))
}

/// Drop every anchor declaration and alias mark at or under `node`.
fn strip_anchor_marks(node: &mut CommentTree) {
    node.meta_mut().anchor = None;
    match node {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(strip_anchor_marks),
        CommentTree::Object(_, fields, _) => fields.values_mut().for_each(strip_anchor_marks),
    }
}

/// Carry a scalar's source spelling through a plain assignment whose value is a static read
/// of it (#2875): `.c = .a` on `a:` (or `a: ~`, `a: True`, `a: 0x1F`) writes `c:` (`c: ~`,
/// `c: True`, `c: 0x1F`), because go-yaml's `Set` copies the whole source node, text and all,
/// where the value alone reads back as `null`, `true`, `31`.
///
/// The same provenance gap [`propagate_assign_alias_marks`] closes for an alias mark: the
/// reconciled tree knows nothing about the write's *source* path, so a target that is new or
/// rewritten has no spelling of its own. Only the spelling is copied here, not the rest of the
/// node's presentation (quoting, flow style, a trailing comment), which `yq` copies as well and
/// which is a wider gap of its own. The spelling is kept only while it still names the value the
/// target now holds, the check the writer applies again when it prints. The source is read from
/// the finished tree, so a source a *later* stage rewrites (`.c = .a | .a = 5`) has no spelling
/// left to copy and its target prints the plain value.
fn propagate_assign_spellings(expr: &Expr, value: &OwnedValue, tree: &mut CommentTree) {
    // Every step below reads from and writes to the document root, so a stage that navigates
    // first (`.x | .c = .a`) or filters (`select(..)`) would copy from the wrong node.
    if !is_plain_assign_chain(expr) {
        return;
    }
    let Some(stages) = collect_assign_chain(expr) else {
        return;
    };
    for (path_expr, value_expr) in stages {
        let (Some(path_steps), Some(value_steps)) =
            (static_nav_steps(path_expr), static_nav_steps(value_expr))
        else {
            continue;
        };
        // The target is a copy of the source node, so it takes the source's spelling or, when the
        // source has none, none at all: `.c = .a | .c = .b` leaves `c` as `b` was written.
        let Some(spelling) = comment_tree_at_path_mut(tree, &value_steps)
            .map(|node| node.meta().spelling().map(str::to_string))
        else {
            continue;
        };
        let Some(written) = owned_value_at(value, &meta_path_of(&path_steps)) else {
            continue;
        };
        let spelling = spelling.filter(|spelling| spelling_names_value(spelling, written));
        // The value is there (checked above), so a tree that stops short of it (a key the
        // write created under a new mapping) is grown to reach it.
        if let Some(node @ CommentTree::Leaf(_)) =
            comment_tree_at_path_or_create_mut(tree, &path_steps)
        {
            let meta = node.meta().with_spelling(spelling);
            *node.meta_mut() = meta;
        }
    }
}

/// Whether `expr` is nothing but plain `=` assignments run at the document root: assignments
/// piped into one another, optionally parenthesised or ended by an identity.
fn is_plain_assign_chain(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { .. } => true,
        Expr::Paren(inner) | Expr::Optional(inner) => is_plain_assign_chain(inner),
        Expr::Pipe(stages) => stages
            .iter()
            .all(|stage| matches!(stage, Expr::Identity) || is_plain_assign_chain(stage)),
        _ => false,
    }
}

/// One step of the path a resolved `Expr::MetaAssign` write (#798) addresses
/// in a result document -- owned rather than borrowed from the AST like
/// [`TreeStep`], because it comes out of evaluating `path(TARGET)` against
/// the document, not out of the target's syntax. That is what lets `.[]`,
/// `..`, `.a[-1]` and a computed `.[(.i)]` resolve at every candidate the
/// same way a static `.a.b` does (real yq writes every candidate:
/// `.[] line_comment = "hi"` on `a: 1\nb: 2` => `a: 1 # hi` / `b: 2 # hi`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum MetaPathStep {
    Key(String),
    Index(usize),
}

/// The concrete effect of one resolved `Expr::MetaAssign` write (#798),
/// computed once by [`resolve_meta_assign_writes`] before any per-result
/// `CommentTree` exists to mutate.
enum MetaEffect {
    /// The stored comment text (see [`meta_comment_text`]), or `None` to
    /// clear -- an empty-string RHS, matching `comments=""`'s clearing
    /// behaviour (live-verified against pinned yq: `.a line_comment = ""`
    /// on `a: 1 # x` => `a: 1`).
    LineComment(Option<String>),
    Style(&'static str),
    /// `tag = "!!str"` (#2796): the text the right-hand side gave, applied as go-yaml's encoder
    /// does ([`apply_tag`]): written unless it is the tag the scalar resolves to anyway, and
    /// `!!str` quotes a scalar that would read back as another type. An empty text clears the tag.
    Tag(String),
    /// `None` clears the anchor (live-verified: `.a anchor = ""` on
    /// `a: &z 1` => `a: 1`).
    Anchor(Option<String>),
    /// `alias = "x"` (#5483): the node becomes a `*x` of the anchor `x`. Only the mark is written:
    /// the node keeps its value, and [`enforce_anchor_soundness`] keeps `*x` only where an earlier
    /// `&x` holds an identical value, so an alias of nothing prints as the value it has, where yq
    /// prints a `*x` it cannot read back. An empty text writes nothing (yq leaves the node alone).
    Alias(String),
    /// `head_comment = ""`, `foot_comment = ""` and `comments = ""` (#2796): drop the
    /// standalone head lines, the trailing line comment and/or the standalone foot lines of
    /// the node. Only the clearing form is supported; see [`apply_clear`] for where each slot
    /// lives in the comment tree.
    Clear {
        head: bool,
        line: bool,
        foot: bool,
    },
    /// `. head_comment = "x"`, `. foot_comment = "x"` and `. comments = "x"` on the document root
    /// (#2796): replace its standalone head and/or foot lines (and, for `comments`, its line
    /// comment, which only a flow or empty container prints). The lines are the rendered
    /// `# ` lines; a scalar root takes none of it, as in yq.
    SetRoot {
        head: Option<Vec<String>>,
        foot: Option<Vec<String>>,
        line: Option<String>,
    },
    /// `.a.b head_comment = "x"` and friends on a scalar mapping value or sequence item in a
    /// block collection (#2796). yq prints what is set on such a node where go-yaml's emitter
    /// flushes it, not above or below the node: see [`apply_set_entry`].
    SetEntry {
        head: Option<Vec<String>>,
        foot: Option<Vec<String>>,
        line: Option<String>,
    },
    /// `(.a | key) head_comment = "x"` and friends: the mapping key's own head, foot and line
    /// comment (#2796), which is what yq keeps above and below an entry. See [`apply_set_key`].
    SetKey {
        head: Option<Vec<String>>,
        foot: Option<Vec<String>>,
        line: Option<String>,
    },
}

/// One resolved metadata write: which node, and what to do to it.
struct ResolvedMetaWrite {
    /// The assignment this write came from, among those of the pipe (#2796): the targets of one
    /// `PATHS head_comment = "x"` share it, and are judged against the comments the pipe had
    /// before it, not against what its own earlier targets deposited.
    batch: usize,
    path: Vec<MetaPathStep>,
    /// The write addresses the mapping *key* node of the member at `path` (`...` visits those;
    /// `..` and a path do not) rather than its value (#2796).
    on_key: bool,
    effect: MetaEffect,
}

/// The [`MetaSlot`]s this write pass can actually apply. `tag` already errors from
/// `eval_meta_assign` (`src/jq/eval.rs`) during the real evaluation this
/// pass runs *before* -- nothing to resolve for it here, and reporting
/// again would double the diagnostic. `head_comment`/`foot_comment`/`comments` apply only as
/// the clearing form `= ""` (#2796); a non-empty text is reported from here.
#[derive(Clone, Copy)]
enum WritableSlot {
    LineComment,
    Style,
    Anchor,
    /// `alias = "x"` (#5483): see [`MetaEffect::Alias`].
    Alias,
    /// `tag = "!!str"` (#2796): see [`MetaEffect::Tag`].
    Tag,
    HeadComment,
    FootComment,
    Comments,
    /// `line_comment` aimed at a mapping key node (`...` only, #2796); never produced by
    /// [`WritableSlot::of`].
    KeyLineComment,
}

impl WritableSlot {
    fn of(slot: MetaSlot) -> Option<Self> {
        match slot {
            MetaSlot::LineComment => Some(Self::LineComment),
            MetaSlot::Style => Some(Self::Style),
            MetaSlot::Anchor => Some(Self::Anchor),
            MetaSlot::Alias => Some(Self::Alias),
            MetaSlot::HeadComment => Some(Self::HeadComment),
            MetaSlot::FootComment => Some(Self::FootComment),
            MetaSlot::Comments => Some(Self::Comments),
            MetaSlot::Tag => Some(Self::Tag),
            // A key rename is a write to the value, done by the evaluator (#6089).
            MetaSlot::KeyName => None,
        }
    }
}

/// Real yq's accepted `style =` vocabulary, live-verified against pinned
/// v4.53.3 (`unknown style bogus` for anything else). Every name in it renders
/// in the DOM emitter: `literal`/`folded` since #2707, `tagged` since #4066.
fn validate_style(s: &str) -> Option<&'static str> {
    match s {
        "" => Some(""),
        "flow" => Some("flow"),
        "double" => Some("double"),
        "single" => Some("single"),
        "literal" => Some("literal"),
        "folded" => Some("folded"),
        "tagged" => Some("tagged"),
        _ => None,
    }
}

/// The text a `line_comment = s` write stores in `NodeMeta.comment`, or
/// `None` for a clearing write.
///
/// `NodeMeta.comment` holds the raw trailing text *with* its leading `# `
/// (see `line_comment_raw_checked`'s own `strip_prefix("# ")` on the read
/// side, and [`trailing_comment_suffix`], which adds only the separating
/// space) -- not bare text. A multi-line `s` is stored one rendered comment
/// line per `\n`, exactly as real yq's go-yaml emitter renders it
/// (live-verified against pinned v4.53.3, every rule below):
///
/// - a line already starting with `#` is kept verbatim (`"#raw"` renders
///   `a: 1 #raw`, not `# #raw`); any other non-empty line gets `# `
///   (`"  #x"` renders `#   #x`);
/// - an empty line stays empty (`"m\n\nl"` renders a blank line between the
///   two comment lines, not `#`);
/// - trailing newlines are dropped (`"m\n"` and `"m\n\n"` both render
///   `# m`), a leading one is not (`"\nl"` renders an empty first line, so
///   the value's line ends in the separating space alone);
/// - `""` clears.
///
/// The per-line indentation and real yq's blank line before a top-level
/// continuation are the emitter's business -- see [`trailing_comment_suffix`].
fn meta_comment_text(s: &str) -> Option<String> {
    let s = s.trim_end_matches('\n');
    if s.is_empty() {
        return None;
    }
    Some(
        s.split('\n')
            .map(|line| {
                if line.is_empty() || line.starts_with('#') {
                    line.to_string()
                } else {
                    format!("# {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// The anchor name an `anchor = s` write declares (`None` clears), or real
/// yq's own refusal for a name its emitter cannot write.
///
/// The rule is go-yaml's emitter check as measured on pinned v4.53.3, not
/// YAML 1.2's anchor grammar: every printable ASCII byte is accepted
/// (`x+y`, `x/y`, `x@y`, `x?y`, `x'y`, `x"y`, `x#y`, `&x`, `*x`, ... all
/// emit) except the flow indicators `,`/`[`/`]`/`{`/`}`, the mapping
/// indicator `:`, and whitespace; a non-ASCII name (`ü`, `€`) is refused
/// too. Refusing matters: the emitter would otherwise write `&bad name 1`
/// for `"bad name"` and change the value on read-back.
fn meta_anchor_name(s: &str) -> Result<Option<String>, EvalError> {
    anchor_or_alias_name(s, "anchor")
}

/// The anchor name an `alias = s` write points at (#5483; `None` for an empty text, which yq
/// leaves alone, unlike `anchor = ""`, which clears), or real yq's refusal. The emitter checks an
/// alias name by the same rule as an anchor name ([`meta_anchor_name`]): `x y`, `a,b`, `a:b` and
/// `é` are refused, `&q`, `*q` and `5` (the text of a number) are accepted. Every row is captured
/// from yq v4.53.3.
fn meta_alias_name(s: &str) -> Result<Option<String>, EvalError> {
    anchor_or_alias_name(s, "alias")
}

/// [`meta_anchor_name`]'s rule for a name of the given kind (`anchor` or `alias`).
fn anchor_or_alias_name(s: &str, kind: &str) -> Result<Option<String>, EvalError> {
    if s.is_empty() {
        return Ok(None);
    }
    let valid = s
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b',' | b'[' | b']' | b'{' | b'}' | b':'));
    if valid {
        Ok(Some(s.to_string()))
    } else {
        // Real yq's exact text, doubled `yaml: ` prefix included.
        Err(EvalError::new(format!(
            "yaml: yaml: {kind} value must contain valid characters only"
        )))
    }
}

/// The plain (unquoted) YAML spelling of a non-string scalar, or `None` for
/// a string or a container. Used by a `style = "double"`/`"single"` write
/// to turn the scalar *into* that string, which is what real yq's output
/// amounts to (live-verified: `.a style = "double"` on `a: 1` / `a: true` /
/// `a: null` / `a: 1.50` / `a: 1e3` prints `"1"` / `"true"` / `"null"` /
/// `"1.50"` / `"1e3"` -- the source spelling, quoted -- and the result
/// reads back as a string in both tools). Done to the value rather than in
/// the emitter so that an *existing* non-string scalar whose cursor reports
/// a quoted style (`a: !!int "5"`, #747) keeps rendering as it does today.
fn plain_scalar_text(value: &OwnedValue) -> Option<String> {
    match value {
        OwnedValue::SpelledScalar(kind, _) => plain_scalar_text(&kind.canonical()),
        OwnedValue::Null => Some("null".to_string()),
        OwnedValue::Bool(b) => Some(b.to_string()),
        OwnedValue::Int(n) => Some(n.to_string()),
        OwnedValue::Float(f) if f.is_nan() || f.is_infinite() => {
            Some(nonfinite_display_string::<YqSemantics>(*f).to_string())
        }
        OwnedValue::Float(f) => Some(format_float_yq_yaml(*f)),
        OwnedValue::NumberLiteral(_, literal) => Some(literal.to_string()),
        OwnedValue::String(_) | OwnedValue::Array(_) | OwnedValue::Object(_) => None,
    }
}

/// The [`MetaPathStep`] path named by one output of `path(TARGET)`, or
/// `None` for a path component that isn't a key or an index. A negative
/// index is resolved against the array it indexes in `current` (`.a[-1]`
/// on `a: [1, 2]` is `["a", 1]`; real yq writes the last element), and
/// stays unresolvable -- `None` -- when there is no array there yet or it
/// is too short.
fn meta_path_from_value(path: &OwnedValue, current: &OwnedValue) -> Option<Vec<MetaPathStep>> {
    let OwnedValue::Array(steps) = path else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: `path` is always the raw output of the `path(TARGET)` builtin evaluated a few lines up in `resolve_one_meta_assign` -- `path/1` is a jq/yq language invariant that always answers an array of path components (see `Expr::Builtin(Builtin::PathNoArg) => Ok(Some(OwnedValue::Array(..)))` in eval_generic.rs), never any other shape (#798)"
    };
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        // #4079: a numeric, boolean or `null` component that lands on a mapping is the member
        // whose key has that text (`.a[1] style = "double"` on `a: {1: y}`), as yq reads it.
        if !matches!(step, OwnedValue::String(_)) {
            if let (Some(OwnedValue::Object(_)), Some(text)) =
                (owned_value_at(current, &out), plain_scalar_text(step))
            {
                out.push(MetaPathStep::Key(text));
                continue;
            }
        }
        let step = match step {
            OwnedValue::String(k) => MetaPathStep::Key(k.to_string()),
            OwnedValue::Int(i) if *i >= 0 => MetaPathStep::Index(*i as usize),
            OwnedValue::Int(i) => {
                let Some(OwnedValue::Array(items)) = owned_value_at(current, &out) else {
                    return None;
                };
                MetaPathStep::Index(usize::try_from(items.len() as i64 + *i).ok()?)
            }
            _ => return None,
        };
        out.push(step);
    }
    Some(out)
}

/// Navigate `value` by a [`MetaPathStep`] path.
fn owned_value_at<'v>(value: &'v OwnedValue, path: &[MetaPathStep]) -> Option<&'v OwnedValue> {
    let mut node = value;
    for step in path {
        node = match (node, step) {
            (OwnedValue::Object(fields), MetaPathStep::Key(k)) => fields.get(k)?,
            (OwnedValue::Array(items), MetaPathStep::Index(i)) => items.get(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// [`owned_value_at`], mutably.
fn owned_value_at_mut<'v>(
    value: &'v mut OwnedValue,
    path: &[MetaPathStep],
) -> Option<&'v mut OwnedValue> {
    let mut node = value;
    for step in path {
        node = match (node, step) {
            (OwnedValue::Object(fields), MetaPathStep::Key(k)) => fields.get_mut(k)?,
            (OwnedValue::Array(items), MetaPathStep::Index(i)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// [`evaluate_input`], but reporting nothing: `None` for any uncaught
/// error/`break`/`halt` (a partial result counts as one), `Some(outputs)`
/// otherwise. For the metadata write pass's own re-evaluation of pipe
/// stages the real evaluation is about to run anyway -- whatever fails
/// there is reported *there*, once, not a second time here. The same goes
/// for `debug`, `stderr` and `halt_error` output, which is muted (#2709): do
/// not use this for an evaluation whose side effects are the real ones.
fn evaluate_input_quiet(input: &OwnedValue, expr: &jq::Expr) -> Option<Vec<OwnedValue>> {
    // #7025: `system(..)` starts a program, and a probe is a run the real evaluation repeats: it is
    // the real evaluation's alone (`.c = system("cmd")` runs `cmd` once, as yq does).
    if jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, jq::Expr::Builtin(jq::Builtin::System(..)))
    }) {
        return None;
    }
    let doc = input
        .reindexed_without_provenance::<jq::JqSemantics>()
        .ok()
        .map(std::rc::Rc::new)?;
    // The real evaluation runs this stage again and must be the only one to fire its side
    // effects: `debug`, `stderr` and `halt_error` nested in the stage would otherwise write twice
    // (#2709). The conversion is inside the mute too -- a lazy result can still run a builtin.
    jq::with_stderr_muted(
        || match jq::eval_reindexed_document::<YqSemantics>(expr, &doc) {
            QueryResult::One(v) => generic_to_owned::<YqSemantics, _>(&v).ok().map(|v| vec![v]),
            QueryResult::OneCursor(c) => generic_to_owned::<YqSemantics, _>(&c.value())
                .ok()
                .map(|v| vec![v]),
            QueryResult::Many(vs) => vs
                .iter()
                .map(generic_to_owned::<YqSemantics, _>)
                .collect::<Result<_, _>>()
                .ok(),
            QueryResult::None => Some(Vec::new()),
            QueryResult::Owned(v) => Some(vec![v]),
            QueryResult::ManyOwned(vs) => Some(vs),
            QueryResult::Error(_)
            | QueryResult::Break(_)
            | QueryResult::Halt(_)
            | QueryResult::Partial(..) => None,
        },
    )
}

/// How many `Expr::MetaAssign` nodes `expr` contains anywhere, so
/// [`resolve_meta_assign_writes`] can tell a top-level pipe stage it
/// resolved from one buried somewhere it doesn't descend (a `reduce` body,
/// an `as` binding's body, a `def`, ...) and refuse the latter out loud
/// rather than silently leaving it a no-op.
fn count_meta_assigns(expr: &Expr) -> usize {
    let mut count = 0;
    jq::walk::any_subexpr(expr, &mut |e| {
        // A key rename (#6089) is a value write the evaluator did: nothing to resolve here.
        if matches!(
            e,
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName
        ) {
            count += 1;
        }
        false
    });
    count
}

/// The names of the `def`s [`flatten_pipe_stages`] looks through, so a stage calling one can be
/// told from one that does not.
fn leading_def_names<'e>(expr: &'e Expr, out: &mut Vec<&'e str>) {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => leading_def_names(inner, out),
        Expr::Pipe(stages) => stages.iter().for_each(|s| leading_def_names(s, out)),
        Expr::FuncDef { name, then, .. } => {
            out.push(name);
            leading_def_names(then, out);
        }
        _ => {}
    }
}

/// Is a stage nothing but navigation (`.a`, `.[0]`, `.[]`, `..`, and pipes of them)?
fn is_navigation_stage(stage: &Expr) -> bool {
    match stage {
        Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent => true,
        // A spelled integer key (`.[0x1]`, #7999) is a field or an index.
        Expr::IndexExpr { .. } => stage.spelled_int_bracket().is_some(),
        // `Paren`, `Optional` and `Pipe` never reach here: `flatten_pipe_stages` has already
        // looked through them.
        _ => false,
    }
}

/// Does `expr` have a top-level metadata write that comes after a navigation stage, or after a
/// stage that calls a `def` (#2679)?
fn meta_write_behind_navigation(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let Some(first_write) = stages
        .iter()
        .position(|s| reachable_meta_assigns(&[*s]) > 0)
    else {
        return false;
    };
    let mut defs = Vec::new();
    leading_def_names(expr, &mut defs);
    stages[..first_write]
        .iter()
        .any(|s| is_navigation_stage(s) || calls_any_def(s, &defs))
}

/// Does `stage` call one of the `def`s named in `defs`?
fn calls_any_def(stage: &Expr, defs: &[&str]) -> bool {
    jq::walk::any_subexpr(
        stage,
        &mut |e| matches!(e, Expr::FuncCall { name, .. } if defs.contains(&name.as_str())),
    )
}

/// The top-level pipe stages of `expr`, flattened through `Paren`/
/// `Optional`/`Shared` and a leading `def`'s `then` -- the same shapes
/// [`is_alias_sensitive_assign`]'s `is_shape_preserving` sees through, so a
/// metadata write it admitted is a stage here.
fn flatten_pipe_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => flatten_pipe_stages(inner, out),
        Expr::Shared(inner) => flatten_pipe_stages(inner, out), // patchcov: coverage tolerate-line reason="unreachable: `resolve_meta_assign_writes` runs `expr` through this before any evaluation begins (see its own doc comment), and `Expr::Shared` is never constructed by the parser -- only at eval time, by function-call argument substitution (`substitute_func_param` in eval.rs) -- so a pre-evaluation AST can never contain one here (#798)"
        Expr::Pipe(stages) => stages.iter().for_each(|s| flatten_pipe_stages(s, out)),
        Expr::FuncDef { then, .. } => flatten_pipe_stages(then, out),
        _ => out.push(expr),
    }
}

/// Whether a pipe stage passes its input through as its output unchanged,
/// so [`resolve_meta_assign_writes`] needn't re-evaluate it to know the
/// document the next stage sees -- and, for `debug`, *mustn't*: its side
/// effect would print a second time.
fn is_value_identity_stage(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Identity | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_))
    )
}

/// Whether `builtin` answers a metadata slot of the node it is evaluated at: the cursor
/// metadata set the evaluator shares, plus whether a node is an alias and which file it is from.
fn is_node_metadata_slot(builtin: &Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Kind
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::Style
            | Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
    )
}

/// Whether a write's left side reads node metadata to choose its nodes (#5479).
///
/// A metadata builtin as the last stage of the path (`(.a | key | line_comment) = "x"`) is the
/// slot being written, which has its own route, so it does not count. One anywhere else
/// (`select(style == "double")`, `if anchor != "" then . else empty end`) does.
fn selects_by_node_metadata(target: &Expr) -> bool {
    fn ends_in_slot(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) => ends_in_slot(inner),
            Expr::Pipe(stages) => stages.last().is_some_and(ends_in_slot),
            Expr::Builtin(builtin) => is_node_metadata_slot(builtin),
            _ => false,
        }
    }
    !ends_in_slot(target)
        && (jq::walk::uses_cursor_metadata_builtins(target)
            || jq::walk::any_subexpr(target, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(Builtin::Kind | Builtin::FileIndex | Builtin::Filename)
                )
            }))
}

/// Whether a write's left side reads `tag` only to compare it with the tag of a node that holds no
/// nodes (#6895): the node's own tag (`!Ref`) is what yq compares, and the owned document answers the
/// core tag of its value (`!!str`), which selects a custom-tagged scalar wrongly. Resolving on the
/// cursor writes literal paths, which targets that nest (`select(tag == "!!map")` renaming every
/// level) cannot take, so a comparison with `!!map` or `!!seq`, and any other read of `tag`, keeps the
/// owned route. The caller also asks for a document that has an explicit tag.
fn selects_by_tag(target: &Expr) -> bool {
    let mut tag_reads = 0usize;
    let mut scalar_compares = 0usize;
    jq::walk::any_subexpr(target, &mut |e| {
        match e {
            Expr::Builtin(Builtin::Tag | Builtin::Type) => tag_reads += 1,
            Expr::Compare { left, right, .. } => {
                let literal = match (left.as_ref(), right.as_ref()) {
                    (
                        Expr::Builtin(Builtin::Tag | Builtin::Type),
                        Expr::Literal(Literal::String(tag)),
                    )
                    | (
                        Expr::Literal(Literal::String(tag)),
                        Expr::Builtin(Builtin::Tag | Builtin::Type),
                    ) => Some(tag.as_ref()),
                    _ => None,
                };
                if literal.is_some_and(|tag: &str| !matches!(tag, "!!map" | "!!seq")) {
                    scalar_compares += 1;
                }
            }
            _ => {}
        }
        false
    });
    tag_reads > 0 && tag_reads == scalar_compares
}

/// `expr` with the left side of its write (or the argument of its `del`) replaced by what
/// `retarget` makes of it, or `None` when `expr` is not a write or `retarget` declines (#5479).
fn retarget_write(expr: &Expr, retarget: &mut dyn FnMut(&Expr) -> Option<Expr>) -> Option<Expr> {
    Some(match expr {
        Expr::Paren(inner) => retarget_write(inner, retarget)?,
        Expr::Assign { path, value } => Expr::Assign {
            path: Box::new(retarget(path)?),
            value: value.clone(),
        },
        Expr::Update { path, filter } => Expr::Update {
            path: Box::new(retarget(path)?),
            filter: filter.clone(),
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op: *op,
            path: Box::new(retarget(path)?),
            value: value.clone(),
        },
        Expr::AlternativeAssign { path, value } => Expr::AlternativeAssign {
            path: Box::new(retarget(path)?),
            value: value.clone(),
        },
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } => Expr::MetaAssign {
            target: Box::new(retarget(target)?),
            slot: *slot,
            value: value.clone(),
            is_update: *is_update,
        },
        Expr::Builtin(Builtin::Del(paths)) => {
            Expr::Builtin(Builtin::Del(Box::new(retarget(paths)?)))
        }
        _ => return None,
    })
}

/// The navigation `.a.b[0]` for one resolved `path()` result, or `None` for a path with a step
/// that is not a string or an integer.
///
/// Plain field and index steps rather than `getpath(...)`: a write takes a thousand of these in
/// one pass, where the same number of `getpath` targets cost time quadratic in their count.
fn navigation_for(path: &OwnedValue) -> Option<Expr> {
    let OwnedValue::Array(steps) = path else {
        return None;
    };
    let mut stages = Vec::with_capacity(steps.len());
    for step in steps {
        stages.push(match step {
            OwnedValue::String(key) => Expr::Field(key.to_string()),
            OwnedValue::Int(idx) => Expr::Index {
                idx: *idx,
                key: None,
            },
            _ => return None,
        });
    }
    Some(match stages.len() {
        0 => Expr::Identity,
        1 => stages.remove(0),
        _ => Expr::Pipe(stages.into()),
    })
}

/// A write whose left side selects nodes by what only the document knows about them
/// (`(.. | select(style == "double")) style = "single"`) resolved to the literal paths of the
/// nodes it selects (#5479).
///
/// A write resolves its left side against the owned document, which holds values and nothing
/// else, so every metadata builtin answers its empty default there and the selection matches
/// nothing: the write was a silent no-op, where the read of the same expression selects
/// correctly because it runs against the cursor. This asks the cursor for `<left side> | path`
/// and rewrites the left side into the navigation to each path (`empty` for none), which the
/// write handles like any other literal target.
///
/// Only a write the document is the input of: the whole expression, or the first stage of a
/// pipe. A later stage reads the document the stages before it left, which has no cursor.
///
/// A `def` in front of the program keeps the write below it the document's: it is resolved with
/// the definitions in scope of the cursor's query (#8054), so `def f: style == ""; del(.[] |
/// select(f))` (`--jq-extensions`) keeps the quoted scalars, as `del(.[] | select(style == ""))`
/// does in yq.
///
/// `None` when that write's left side selects by no metadata or its paths cannot be resolved (an
/// error, or a key that is not a string or an integer), in which case the write runs as written.
fn resolve_metadata_write_targets<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    resolve_metadata_write_targets_in(cursor, expr, &[], false)
}

/// [`resolve_metadata_write_targets`] below the definitions `defs`, outermost first. `wrapped` is
/// whether a `def`, a collect, a leading `.` or an outer pipe stands around the write (#8054): a
/// write there that the cursor finds selects nothing runs as written, as before, since resolving it
/// to `empty` would no longer create a missing key its navigation names (`(.x[] | select(style ==
/// "")) = 1` gives `x: []` in yq).
fn resolve_metadata_write_targets_in<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    defs: &[&Expr],
    wrapped: bool,
) -> Option<Expr> {
    if let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = expr
    {
        let mut scope = defs.to_vec();
        scope.push(expr);
        let then = resolve_metadata_write_targets_in(cursor, then, &scope, true)?;
        return Some(Expr::FuncDef {
            name: name.clone(),
            params: params.clone(),
            body: body.clone(),
            then: Box::new(then),
            bound: succinctly::jq::FuncDefBound::default(),
        });
    }
    // A collect hands its body the document (`[del(.[] | select(style == ""))]`), and so does a
    // `.` in front of the write (`. | del(...)`); the first stage of a pipe is resolved the same
    // way (`[(.. | select(tag == "!!str")) |= upcase] | length`).
    match expr {
        Expr::Array(body) => resolve_metadata_write_targets_in(cursor, body, defs, true)
            .map(|body| Expr::Array(Box::new(body))),
        Expr::Pipe(stages) => match &stages[..] {
            [Expr::Identity, rest @ ..] if !rest.is_empty() => {
                resolve_metadata_write_targets_in(cursor, &Expr::pipe(rest.to_vec()), defs, true)
                    .map(|rest| Expr::Pipe(vec![Expr::Identity, rest].into()))
            }
            _ => {
                let first = stages.first()?;
                let around =
                    wrapped || retarget_write(first, &mut |_| Some(Expr::Identity)).is_none();
                let first = resolve_metadata_write_targets_in(cursor, first, defs, around)?;
                let mut stages: Vec<Expr> = stages.iter().cloned().collect();
                stages[0] = first;
                Some(Expr::Pipe(stages.into()))
            }
        },
        write => {
            let decline_empty = wrapped && !is_del(write);
            retarget_write(write, &mut |target| {
                cursor_metadata_target(cursor, target, defs, decline_empty)
            })
        }
    }
}

/// One write target that selects nodes by node metadata, resolved on the cursor (#5479, #8020,
/// #8037): `None` when it selects by none, which runs as written.
///
/// The target is split into its navigation and a tail of node readers (`line`, `kind`, `tag`,
/// `path`, the comment readers, ..., and `key`). The navigation is resolved to the path of each
/// node it selects, and each becomes that path with the tail after it (`.b | line`, or the tail
/// alone at the root), which the evaluator then takes as yq does: a reader's answer keeps the slot
/// of the node it read for a `del()` and is a fresh node for a write, and `key` renames.
///
/// A `path` names a document node only for an output that is one: a fresh node has a path too --
/// `[]` for a literal or a reader's answer at the root, the path of the node it was copied from for
/// a constructor (`{"a": 1} | .a` answers `["a"]`) -- and rewriting that into navigation wrote or
/// deleted a document node yq never touches (`del(.a, line)` deleted the document, `(.b |
/// select(kind == "map") | {"a": 1} | .a) = 9` set the top-level `a`). So only a navigation that
/// navigates and filters is resolved. Any other one refuses rather than running as written: the
/// owned value answers every metadata reader's default, so its `select` would keep nodes yq
/// leaves. So does a `..` below a step down on a document with aliases, as yq's `..` stops at an
/// alias and the owned walk would reach the anchor through it.
///
/// A target whose paths cannot be resolved (an error, or a key that is not a string or an
/// integer) refuses too: run as written, its selection would keep nodes yq leaves.
///
/// `defs` are the definitions the write is below, outermost first: the query runs inside them.
fn cursor_metadata_target<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    target: &Expr,
    defs: &[&Expr],
    decline_empty: bool,
) -> Option<Expr> {
    fn flatten<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match strip_parens(expr) {
            Expr::Pipe(stages) => stages.iter().for_each(|stage| flatten(stage, out)),
            other => out.push(other),
        }
    }
    // A comma is resolved member by member, so a member that selects by metadata is resolved on
    // the cursor while a reader or a literal beside it is left to the evaluator, which applies
    // yq's rule to it: `del(1, (.. | select(style == "x")))` keeps the document.
    if let Expr::Comma(members) = strip_parens(target) {
        let mut changed = false;
        let members = members
            .iter()
            .map(|member| {
                let resolved = cursor_metadata_target(cursor, member, defs, decline_empty);
                changed |= resolved.is_some();
                resolved.unwrap_or_else(|| member.clone())
            })
            .collect();
        return changed.then(|| Expr::Paren(Box::new(Expr::Comma(members))));
    }
    let mut stages = Vec::new();
    flatten(target, &mut stages);
    let is_reader = |stage: &Expr| match strip_parens(stage) {
        Expr::Builtin(b) => {
            is_node_metadata_slot(b)
                || matches!(b, Builtin::Tag | Builtin::PathNoArg | Builtin::Key)
        }
        _ => false,
    };
    // A value derived from a node keeps that node's slot as a `del()` target in yq (#4476):
    // `tostring`, `length`, `tojson`, `type`, `not`, `@json`.
    let is_deriving = |stage: &Expr| {
        matches!(
            strip_parens(stage),
            Expr::Builtin(Builtin::ToString | Builtin::Length | Builtin::ToJson | Builtin::Type)
                | Expr::Not
                | Expr::Format(FormatType::Json | FormatType::YqJson(_) | FormatType::YqYaml(_))
        )
    };
    let opens_tail = |stage: &Expr| is_reader(stage) || is_deriving(stage);
    // The tail starts at a reader or a deriving stage and holds those and the `select`s that test
    // their answer without reading metadata (`line | select(. > 1)`), which keep its fresh node.
    let in_tail = |stage: &Expr| {
        opens_tail(stage)
            || matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(cond))
                if !selects_by_node_metadata(cond) && !jq::walk::uses_cursor_metadata_builtins(cond))
    };
    let mut split = stages
        .iter()
        .rposition(|stage| !in_tail(stage))
        .map_or(0, |at| at + 1);
    while split < stages.len() && !opens_tail(stages[split]) {
        split += 1;
    }
    let (navigation, tail) = stages.split_at(split);
    if navigation.is_empty() {
        return None;
    }
    // A selection the owned value cannot run exactly: one that reads node metadata
    // (`select(style == "")`, `tag`/`type` by `selects_by_tag`'s rule), or one that can read it
    // through `eval(..)` or a `def` call. A reader that only answers a node -- a stage of its own, or a member of a comma or a
    // `first(..)` of navigation and readers (`first(.a, line)`, `.b | (style, .)`) -- selects
    // nothing, and the evaluator takes its fresh node as yq does. A condition with an effect of its
    // own (`input`, `debug`, `halt`) is not run twice: the target runs as written.
    let explicit_tags = cursor.index().has_explicit_tags();
    let mut effectful = false;
    // `eval(..)` runs its program detached from the document, so even the cursor answers
    // `eval("style")` with `""`: a target whose selection holds one refuses.
    let mut inexact = false;
    let filters = navigation.iter().any(|stage| {
        if answers_without_selecting(stage, &is_reader) {
            return false;
        }
        let beyond_values = jq::walk::any_subexpr(stage, &mut |e| match e {
            Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                effectful |=
                    condition_has_effect(cond) || (calls_a_def(cond) && defs_have_effect(defs));
                // Beyond the direct metadata reads (`selects_by_node_metadata`, and `tag`/`type`
                // by `selects_by_tag`'s rule, #6895), a condition can read metadata the owned value
                // does not hold through `eval(..)` or a call of a `def`; `eval` runs detached from
                // the document even on the cursor, so a target with one refuses.
                let detached = jq::walk::contains_builtin(cond, |b| {
                    matches!(b, Builtin::EvalExpr(..) | Builtin::Load(..))
                });
                // The cursor reads a scalar's value and through an alias as the owned value does,
                // so a condition that yq answers from the text or the alias node itself
                // (`. == true` on `True`, `has("p")` on `*x`) is not resolved there either.
                inexact |= detached
                    || jq::yq_condition_reads_differently_on_owned(
                        cond,
                        jq::yq_owned_document::current(),
                    );
                detached
                    || jq::walk::any_subexpr(cond, &mut |e| {
                        matches!(e, Expr::FuncCall { .. } | Expr::DefCall { .. })
                    })
            }
            _ => false,
        });
        beyond_values || selects_by_node_metadata(stage) || (explicit_tags && selects_by_tag(stage))
    });
    if effectful {
        return None;
    }
    // A navigation that starts at a fresh node (`1 | select(kind == "scalar")`, `line |
    // select(true)`) selects among nodes of its own, whose metadata the owned value answers as yq
    // does, and has no document node to resolve: it runs as written.
    let fresh_start = matches!(
        strip_parens(navigation[0]),
        Expr::Literal(_) | Expr::Array(_) | Expr::Object(_)
    ) || is_reader(navigation[0]);
    // A tail of readers or deriving stages after a `..` on a document with aliases: the evaluator
    // does not rewrite it to its navigation there, as the owned walk goes on through an alias where
    // yq's `..` stops, and the cursor's `..` stops as yq's does (`[.e | .. | path]` is `[["e"]]` in
    // both). Only pure navigation: a value condition (`has("p")`, `. == true`) is not answered as
    // yq does on such a document even on the cursor, which reads through an alias.
    let descends = navigation.iter().any(|stage| {
        jq::walk::any_subexpr(stage, &mut |e| {
            matches!(e, Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys)
        })
    });
    let tail_needs_cursor = !tail.is_empty()
        && descends
        && jq::yq_owned_document::current().aliases_or_merge_keys
        && navigation.iter().all(|stage| is_pure_navigation(stage));
    if !(filters || tail_needs_cursor) || fresh_start {
        return None;
    }
    let navigation_expr = Expr::pipe(navigation.iter().map(|stage| (*stage).clone()).collect());
    let refusal = |why: &str| {
        Some(Expr::Error(Some(Box::new(Expr::Literal(Literal::String(
            format!("Invalid path expression: {why}").into(),
        ))))))
    };
    if inexact {
        return refusal(
            "this document holds what yq reads differently in that selection (an alias, a merge \
             key, a spelled true/false/null, or eval)",
        );
    }
    if !navigates_and_filters_only(&navigation_expr) {
        return refusal("a target that selects by node metadata must navigate and filter only");
    }
    let query = Expr::Pipe(vec![navigation_expr, Expr::Builtin(Builtin::PathNoArg)].into());
    // Inside the definitions the write is below, each a copy of its `def` around the query.
    let query = defs.iter().rev().fold(query, |query, def| {
        let mut def = (*def).clone();
        if let Expr::FuncDef { then, bound, .. } = &mut def {
            **then = query;
            *bound = succinctly::jq::FuncDefBound::default();
        } // patchcov: coverage tolerate-line reason="unreachable: resolve_metadata_write_targets_in pushes only FuncDef nodes into defs"
        def
    });
    let mut scratch = ErrorSink::default();
    let results = evaluate_yaml_cursor_core(
        cursor,
        &query,
        &mut scratch,
        false,
        false,
        false,
        CoreRoute::inner(None),
    );
    // A selection the cursor cannot finish (`select(style == "" or (. - 1) > 0)` over a string, an
    // error in yq too) is not run as written instead: the owned value would answer its metadata
    // reads with their defaults and keep nodes yq leaves, which a write then overwrites.
    let unresolved = "the selection could not be resolved on the document";
    let Ok(results) = results else {
        return refusal(unresolved);
    };
    if scratch.hit() {
        return refusal(unresolved);
    }
    let mut matched = Vec::with_capacity(results.len());
    for (path, _) in &results {
        let Some(at) = navigation_for(path) else {
            return refusal(unresolved);
        };
        let at_root = matches!(at, Expr::Identity);
        // The root has no key, and a reader's answer at the root has none either: a tail with
        // `key` answers nothing there.
        if at_root
            && tail
                .iter()
                .any(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::Key)))
        {
            continue;
        }
        let mut member: Vec<Expr> = Vec::with_capacity(tail.len() + 1);
        if !at_root || tail.is_empty() {
            member.push(at);
        }
        member.extend(tail.iter().map(|stage| (*stage).clone()));
        matched.push(Expr::pipe(member));
    }
    if matched.is_empty() && decline_empty {
        return None;
    }
    Some(match matched.len() {
        // Nothing selected: `empty` with the tail kept, so a key rename stays spelled `PATH | key`.
        0 => Expr::pipe(
            core::iter::once(Expr::Builtin(Builtin::Empty))
                .chain(tail.iter().map(|stage| (*stage).clone()))
                .collect(),
        ),
        1 => matched.remove(0),
        _ => Expr::Paren(Box::new(Expr::Comma(matched))),
    })
}

/// Whether `write` is a `del()`.
fn is_del(write: &Expr) -> bool {
    matches!(strip_parens(write), Expr::Builtin(Builtin::Del(_)))
}

/// Whether a selection's condition has an effect of its own (`input`, `debug`, `stderr`, `halt`,
/// `system`), which running it a second time would repeat (#8020, #8054).
fn condition_has_effect(cond: &Expr) -> bool {
    jq::walk::uses_input_builtins(cond)
        || jq::walk::can_halt(cond)
        || jq::walk::contains_builtin(cond, |b| {
            matches!(
                b,
                Builtin::Debug | Builtin::DebugMsg(_) | Builtin::Stderr | Builtin::System(..)
            )
        })
}

/// Whether `cond` calls a `def` (a body a parsed program does not hold at the call).
fn calls_a_def(cond: &Expr) -> bool {
    jq::walk::any_subexpr(cond, &mut |e| matches!(e, Expr::FuncCall { .. }))
}

/// Whether a body of the definitions `defs` (`FuncDef` nodes) has an effect of its own
/// ([`condition_has_effect`]) or raises (`error`), which a condition calling it would repeat or
/// whose message a resolution on the cursor would replace (#8054).
fn defs_have_effect(defs: &[&Expr]) -> bool {
    defs.iter().any(|def| {
        matches!(def, Expr::FuncDef { body, .. }
            if condition_has_effect(body)
                || jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Error(_))))
    })
}

/// Whether `target` can answer its own input, the document it starts at: `.`, `..` and `select`
/// pass it on, a step down (`.a`, `.[0]`, `.[]`, a slice) does not, a comma can when a member can,
/// and anything else (`first(..)`, whose yq answer differs from jq's) is taken to (#8054).
fn may_yield_its_input(target: &Expr) -> bool {
    match strip_parens(target) {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate | Expr::Slice { .. } => false,
        Expr::Optional(inner) => may_yield_its_input(inner),
        Expr::Pipe(stages) => stages.iter().all(may_yield_its_input),
        Expr::Comma(members) => members.iter().any(may_yield_its_input),
        _ => true,
    }
}

/// Whether `--eval-all` answers `expr` as it would answer each document on its own because it is a
/// `del()` of its own that selects by node metadata (#8054): `ea 'del(.[] | select(style == ""))'`
/// deleted every key, as the owned value answers every node's style `""`.
///
/// The `del()` may sit below top-level `def`s, and its target navigates and filters only
/// ([`navigates_and_filters_only`]) and selects by node metadata, or calls a `def` that may
/// (`jq::yq_target_selects_by_node_metadata`). yq's `del` resolves its target over every document of
/// the context, and a `select` tests each node on its own, so each document's answer is its own;
/// the per-document route resolves the selection on each document's cursor
/// (`resolve_metadata_write_targets`). It stays on the owned route when:
///
/// - the target holds a slice, whose answer has no parent in yq either;
/// - the target can answer a document itself ([`may_yield_its_input`]): yq's delete walks the
///   matches of every document together, back to front, and stops at the first one with no
///   parent, so it removes the last matched document and keeps the matches before it, which no
///   document answers on its own;
/// - a condition has an effect of its own, or calls a `def` that has one or raises
///   ([`defs_have_effect`]), as the gate's dry run would repeat it;
/// - a condition the cursor resolution may refuse on some document ([`jq::yq_condition_shape_needs`]:
///   `length` over an alias, `== true` over `True`).
///
/// A write stays there too: its cursor resolution writes the nodes it finds, where yq creates a
/// key a navigation through a missing one names (`(.x[] | select(style == "")) = 1` gives
/// `x: []`).
fn eval_all_metadata_write_per_document(expr: &Expr) -> bool {
    let mut defs = Vec::new();
    let mut program = expr;
    while let Expr::FuncDef { then, .. } = strip_parens(program) {
        defs.push(strip_parens(program));
        program = then;
    }
    let Expr::Builtin(Builtin::Del(target)) = strip_parens(program) else {
        return false;
    };
    jq::yq_target_selects_by_node_metadata(target, true)
        && navigates_and_filters_only(target)
        && !may_yield_its_input(target)
        && !jq::walk::any_subexpr(target, &mut |e| match e {
            // A slice answers a fresh array with no parent in yq (`CreateReplacement`), which stops
            // the delete's walk over every document, and the cursor's path of a node below one
            // holds a slice step the resolution cannot write back.
            Expr::Slice { .. } | Expr::SliceExpr { .. } => true,
            Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                let needs = jq::yq_condition_shape_needs(cond);
                condition_has_effect(cond)
                    || (calls_a_def(cond) && defs_have_effect(&defs))
                    || needs.aliases_or_merge_keys
                    || needs.spelled_bools
                    || needs.spelled_nulls
            }
            _ => false,
        })
}

/// Whether `stage` only answers nodes, without choosing among them by a condition: navigation,
/// node readers (`is_reader`), and commas, pipes and `first`/`last` of them (#8020).
fn answers_without_selecting(stage: &Expr, is_reader: &dyn Fn(&Expr) -> bool) -> bool {
    match strip_parens(stage) {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent => true,
        Expr::Optional(inner)
        | Expr::FirstExpr(inner)
        | Expr::LastExpr(inner)
        | Expr::Builtin(Builtin::FirstStream(inner) | Builtin::LastStream(inner)) => {
            answers_without_selecting(inner, is_reader)
        }
        Expr::Pipe(stages) => stages
            .iter()
            .all(|s| answers_without_selecting(s, is_reader)),
        Expr::Comma(items) => items
            .iter()
            .all(|s| answers_without_selecting(s, is_reader)),
        other => is_reader(other),
    }
}

/// Whether `stage` only navigates, without a condition: keys, indexes, slices, `.[]`, `..`, through
/// pipes, commas, `?` and parentheses (#8020). The evaluator rewrites a reader tail after such a
/// navigation on the owned value; any other navigation is resolved on the cursor first.
fn is_pure_navigation(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::ArrayKey(_)
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys => true,
        Expr::Optional(inner) => is_pure_navigation(inner),
        Expr::Pipe(stages) => stages.iter().all(is_pure_navigation),
        Expr::Comma(items) => items.iter().all(is_pure_navigation),
        _ => false,
    }
}

/// Whether every output of a write target is a node of the document it navigated to: `.`, `..`,
/// keys, indexes, `.[]`, slices and `select`, through pipes, commas, `?` and parentheses (#8020).
fn navigates_and_filters_only(target: &Expr) -> bool {
    match strip_parens(target) {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::Builtin(Builtin::Select(_)) => true,
        // yq's `first(f)`/`last(f)` pick a child of the context (`first(.[]? | select(f))`).
        Expr::Optional(inner) | Expr::FirstExpr(inner) | Expr::LastExpr(inner) => {
            navigates_and_filters_only(inner)
        }
        Expr::Pipe(stages) => stages.iter().all(navigates_and_filters_only),
        Expr::Comma(items) => items.iter().all(navigates_and_filters_only),
        _ => false,
    }
}

/// Whether `expr` contains a `tag` metadata write anywhere (#2796): the one slot that changes
/// a value a `-o json` output prints (`tag = "!!str"` makes `1` the string `"1"`), so it needs
/// the metadata pass that output otherwise skips.
fn writes_tag(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::Tag,
                ..
            }
        )
    })
}

/// Whether `expr` contains an `alias` metadata write anywhere (#5483): the one slot that puts a
/// `*name` mark in a document that had none, so the soundness pass has to run for it.
fn writes_alias(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::Alias,
                ..
            }
        )
    })
}

/// Whether `expr` contains a `head_comment`, `foot_comment` or `comments` metadata write
/// anywhere (#2796).
fn writes_head_foot_or_comments(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::HeadComment | MetaSlot::FootComment | MetaSlot::Comments,
                ..
            }
        )
    })
}

/// Resolve every `Expr::MetaAssign` pipe stage of `expr` into concrete
/// writes, evaluating each stage's target paths and right-hand side against
/// the document *that stage* sees -- `root_value` for the first stage, and
/// after that the (first) output of re-evaluating each preceding stage,
/// so `.a = 2 | .b line_comment = (.a | tostring)` writes `# 2` and `.a = 2
/// | .a line_comment |= . + "x"` writes `# 2x`, as in real yq (both
/// live-verified). Resolved before any per-result `CommentTree` exists,
/// since comment/style/anchor never depend on which result document is
/// being produced (unlike a real `set_path` write) and a validation
/// failure has to suppress the whole result the way real yq's own "error,
/// no document printed" contract does.
///
/// Returns `None` if anything failed (already reported via `sink`) -- the
/// caller must then suppress the whole result. Three things are *not*
/// failures: a target that resolves to no candidate at all (`.a[]` on a
/// scalar, `.zz[]`; a no-op in real yq too), a right-hand side that yields
/// nothing (`select(false)`; same), and a target or earlier stage whose
/// evaluation errors -- the real evaluation reports that, so the pass just
/// stops resolving there.
///
/// A write under a variable binding (`.b as $x | .a line_comment = $x`, #2705) is a pipe stage
/// of the binding's body, which the real evaluation reaches with `$x` already spliced in as a
/// literal: this pass does the same, evaluating the binding's source against the stage's
/// document and resolving the body once per output with `$x` substituted. Every fork's writes
/// are kept, in order, and applied to every result -- real yq's forks share the node, so the
/// last write wins in each result (`.[] as $x | .a line_comment = $x` prints the last `$x` in
/// both documents, live-verified).
///
/// A metadata write anywhere *else* (inside a `reduce`/`foreach` body, a destructuring `as`
/// pattern, a `def`, ...) is refused explicitly: this pass can't see the document such a write
/// would run against, and a silent no-op is the one outcome #798's own triage ruled out.
fn resolve_meta_assign_writes(
    expr: &Expr,
    root_value: &OwnedValue,
    sink: &mut ErrorSink,
) -> Option<Vec<ResolvedMetaWrite>> {
    let total = count_meta_assigns(expr);
    if total == 0 {
        return Some(Vec::new());
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    // This pass resolves the writes once, against the document it is handed: a filter that asks
    // which document or file it is on before a write (`select(di == 1) | .b comments = ""`)
    // would resolve for the wrong one and silently write nothing for the rest (#2796). A `di`
    // after the last write only shapes what is printed, which this pass never sees.
    if pipeline_asks_which_document(&stages) {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "metadata assignment cannot depend on document_index/file_index/filename (it is \
                 resolved once, against the first document)",
            ),
            &no_location(),
        );
        return None;
    }
    if reachable_meta_assigns(&stages) != total {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "metadata assignment (line_comment/head_comment/foot_comment/comments/style/anchor \
                 = ...) is only supported as a pipe stage, or under a plain `as $var` binding",
            ),
            &no_location(),
        );
        return None;
    }
    // A `def` that a stage ahead of the last write calls (#2679): each stage is re-evaluated
    // alone, with no `def` in scope, so the call fails, the pass stops resolving there and the
    // write is dropped without a word.
    let mut defs = Vec::new();
    leading_def_names(expr, &mut defs);
    let last_meta = stages
        .iter()
        .rposition(|s| reachable_meta_assigns(&[*s]) > 0)
        .unwrap_or(0);
    if stages[..last_meta]
        .iter()
        .any(|stage| calls_any_def(stage, &defs))
    {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "metadata assignment is not supported behind a stage that calls a `def` (#2679)",
            ),
            &no_location(),
        );
        return None;
    }
    let mut out = Vec::new();
    resolve_pipeline_writes(&stages, root_value, sink, &mut out).then_some(out)
}

/// Whether `expr` asks which document or file it is on.
fn asks_which_document(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::DocumentIndex | Builtin::FileIndex | Builtin::Filename
        )
    })
}

/// Whether a stage of `stages` up to and including the last one that holds a metadata write asks
/// which document or file it is on (#2796). A stage under a plain `as $var` binding counts the
/// same way, the binding's source included: [`resolve_pipeline_writes`] resolves its body against
/// the document it is handed, with nothing to answer `di` from.
fn pipeline_asks_which_document(stages: &[&Expr]) -> bool {
    let through_last_meta = stages
        .iter()
        .rposition(|s| reachable_meta_assigns(&[*s]) > 0)
        .map_or(0, |last| last + 1);
    stages[..through_last_meta].iter().any(|stage| match stage {
        Expr::As { expr, body, .. } if reachable_meta_assigns(&[*stage]) > 0 => {
            let mut inner = Vec::new();
            flatten_pipe_stages(body, &mut inner);
            asks_which_document(expr) || pipeline_asks_which_document(&inner)
        }
        _ => asks_which_document(stage),
    })
}

/// How many `Expr::MetaAssign` nodes [`resolve_pipeline_writes`] reaches in `stages`: the
/// stages that are one, plus those under a plain `as $var` binding's body, however deep.
fn reachable_meta_assigns(stages: &[&Expr]) -> usize {
    stages
        .iter()
        .map(|stage| match stage {
            Expr::MetaAssign { slot, .. } => usize::from(*slot != MetaSlot::KeyName),
            Expr::As { body, .. } => {
                let mut inner = Vec::new();
                flatten_pipe_stages(body, &mut inner);
                reachable_meta_assigns(&inner)
            }
            _ => 0,
        })
        .sum()
}

/// Resolve the metadata writes of one flattened pipeline into `out`, `current` being the
/// document its first stage sees. Returns `false` (already reported via `sink`) only on a
/// genuine validation failure; see [`resolve_meta_assign_writes`] for what is not one.
fn resolve_pipeline_writes(
    stages: &[&Expr],
    current: &OwnedValue,
    sink: &mut ErrorSink,
    out: &mut Vec<ResolvedMetaWrite>,
) -> bool {
    let last_meta = stages
        .iter()
        .rposition(|s| reachable_meta_assigns(&[*s]) > 0)
        .unwrap_or(0);
    let mut current = std::borrow::Cow::Borrowed(current);
    for (i, stage) in stages.iter().enumerate() {
        match stage {
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update,
            } => {
                if !resolve_one_meta_assign(target, *slot, value, *is_update, &current, sink, out) {
                    return false;
                }
            }
            Expr::As { expr, var, body } if reachable_meta_assigns(&[*stage]) > 0 => {
                // A source whose evaluation fails is the real evaluation's to report.
                let Some(bound) = evaluate_input_quiet(&current, expr) else {
                    break;
                };
                for value in &bound {
                    let body = jq::substitute_vars(body, [(var.as_str(), value)]);
                    let mut inner = Vec::new();
                    flatten_pipe_stages(&body, &mut inner);
                    if !resolve_pipeline_writes(&inner, &current, sink, out) {
                        return false;
                    }
                }
            }
            _ => {}
        }
        if i >= last_meta {
            break;
        }
        if !is_value_identity_stage(stage) {
            match evaluate_input_quiet(&current, stage).and_then(|vs| vs.into_iter().next()) {
                Some(next) => current = std::borrow::Cow::Owned(next),
                None => break,
            }
        }
    }
    true
}

/// The text a metadata write takes from its right-hand side, evaluated against `input`: the first
/// node it produces, stringified, and the empty string -- which clears the slot -- when it
/// produces none (#4526). yq clears the existing comment, style or anchor for an absent path, a
/// container and an empty output alike (`a: 1 # old` with `.a line_comment = .zz` prints `a: 1`),
/// where a write that did nothing would leave it. `None` when evaluating it failed, after
/// reporting.
fn meta_rhs_text(input: &OwnedValue, value: &Expr, sink: &mut ErrorSink) -> Option<String> {
    let reports_before = sink.report_count();
    let nodes = meta_rhs_nodes(input, value, sink);
    if sink.report_count() != reports_before {
        return None;
    }
    let Some(node) = nodes.into_iter().next() else {
        return Some(String::new());
    };
    let results =
        evaluate_input(&node, &Expr::Builtin(Builtin::ToString), sink).unwrap_or_default();
    if sink.report_count() != reports_before {
        return None;
    }
    match results.into_iter().next() {
        Some(OwnedValue::String(s)) => Some(s.to_string()),
        _ => Some(String::new()),
    }
}

/// The outputs of a metadata write's right-hand side that yq reads as a node to take a text
/// from (#4526). An absent path (`.a line_comment = .zz`) produces no node there, and neither does
/// a container (`= .b` over a mapping or sequence, `= []`); `null`, a scalar
/// and an empty mapping the expression builds (`{}`, which yq reads as its text) are nodes. A member of a top-level `,` is
/// judged on its own, so `(.zz, "y")` writes `y`.
///
/// A path-shaped member is told from the others by `path(MEMBER)` answering one path per output:
/// that path is then looked up in `current`. Any other member (a literal, an arithmetic result)
/// is always a node. Absentness does not survive a stage after the path (`.zz | tostring`), which
/// reads as the text `null` here where yq writes nothing.
fn meta_rhs_nodes(current: &OwnedValue, value: &Expr, sink: &mut ErrorSink) -> Vec<OwnedValue> {
    fn members<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => members(inner, out),
            Expr::Comma(list) => list.iter().for_each(|member| members(member, out)),
            other => out.push(other),
        }
    }
    let mut parts = Vec::new();
    members(value, &mut parts);
    let mut nodes = Vec::new();
    for member in parts {
        let outputs = evaluate_input(current, member, sink).unwrap_or_default();
        let paths = evaluate_input_quiet(
            current,
            &Expr::Builtin(Builtin::Path(Box::new(member.clone()))),
        )
        .filter(|paths| paths.len() == outputs.len());
        for (at, output) in outputs.into_iter().enumerate() {
            let present = paths.as_ref().map_or(true, |paths| {
                meta_path_from_value(&paths[at], current)
                    .map_or(true, |path| owned_value_at(current, &path).is_some())
            });
            // An empty mapping the expression builds (`{}`, `{} | .`, `{} + {}`) is a node whose
            // text is `{}`; one read from the document, and every other container, is not.
            let built_empty_mapping =
                paths.is_none() && matches!(&output, OwnedValue::Object(map) if map.is_empty());
            let container = matches!(output, OwnedValue::Object(_) | OwnedValue::Array(_));
            if present && (!container || built_empty_mapping) {
                nodes.push(output);
            }
        }
    }
    nodes
}

/// The branches of a union of targets, parentheses and nested commas peeled (#6792): `((.a | key),
/// .b)` is `(.a | key)` and `.b`, and any other expression is its own one branch.
fn union_branches(expr: &Expr) -> Vec<&Expr> {
    match expr {
        Expr::Paren(inner) => union_branches(inner),
        Expr::Comma(items) => items.iter().flat_map(union_branches).collect(),
        other => vec![other],
    }
}

/// Resolve one `Expr::MetaAssign` stage against `current`, the document it
/// runs on, pushing one [`ResolvedMetaWrite`] per candidate onto `out`.
/// Returns `false` (after reporting via `sink`) only on a genuine
/// validation failure -- see [`resolve_meta_assign_writes`] for the
/// non-failures.
fn resolve_one_meta_assign(
    target: &Expr,
    slot: MetaSlot,
    value: &Expr,
    is_update: bool,
    current: &OwnedValue,
    sink: &mut ErrorSink,
    out: &mut Vec<ResolvedMetaWrite>,
) -> bool {
    let Some(slot) = WritableSlot::of(slot) else {
        return true;
    };

    // `path(TARGET)` names every candidate, creating nothing -- the real
    // evaluation's `TARGET |= .` (see `eval_meta_assign`) is what pads a
    // missing key/index into existence, and it names the same paths.
    //
    // `...` (#2796) names the same value positions `..` does, plus the key node of every
    // mapping member: those are the candidates a clearing write needs for the comments above
    // and below an entry (`# mid\nb: 2`), which yq keeps on the key.
    let with_keys = matches!(target, Expr::RecursiveDescentWithKeys);
    // `(PATH | key)` addresses the key node of the member `PATH` names (#2796).
    let key_prefix = target.key_node_prefix();
    // A union of targets (`((.a | key), .b)`) takes each branch on its own (#6792): a `(PATH | key)`
    // branch names key nodes, the others values, and a branch must not be lost for being
    // spelled inside a comma, where the whole target is no `(PATH | key)`.
    let branches = union_branches(target);
    let mixed_keys = key_prefix.is_none()
        && !with_keys
        && branches.len() > 1
        && branches
            .iter()
            .any(|branch| branch.key_node_prefix().is_some());
    if (with_keys || key_prefix.is_some() || mixed_keys)
        && matches!(
            slot,
            WritableSlot::Style | WritableSlot::Anchor | WritableSlot::Alias | WritableSlot::Tag
        )
    {
        // Their key-node counterparts (a quoted key, an `&anchor` on a key, a tag on a key) are not modelled for
        // a write, and applying them to the value node would be wrong rather than missing.
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "`...` and `(PATH | key)` are only supported with the comment slots (#2796)",
            ),
            &no_location(),
        );
        return false;
    }
    // A key target keeps the members only: the key of a sequence item is its index, not a node.
    let key_target = key_prefix.is_some() || mixed_keys;
    let mut paths: Vec<(Vec<MetaPathStep>, bool)> = Vec::new();
    let one_target = [target];
    let per_branch: &[&Expr] = if mixed_keys { &branches } else { &one_target };
    for branch in per_branch {
        let branch_prefix = if mixed_keys {
            branch.key_node_prefix()
        } else {
            key_prefix.clone()
        };
        let path_target = if with_keys {
            Expr::RecursiveDescent
        } else if let Some(prefix) = &branch_prefix {
            prefix.clone()
        } else {
            (*branch).clone()
        };
        let path_expr = Expr::Builtin(Builtin::Path(Box::new(path_target)));
        // A branch the evaluation cannot take leaves the whole target unresolved, as a target of
        // one branch does: the real evaluation reports it, and nothing is written for the rest.
        let Some(found) = evaluate_input_quiet(current, &path_expr) else {
            return true;
        };
        let is_key = branch_prefix.is_some();
        paths.extend(
            found
                .iter()
                .filter_map(|p| meta_path_from_value(p, current))
                .filter(|path| !is_key || matches!(path.last(), Some(MetaPathStep::Key(_))))
                .map(|path| (path, is_key)),
        );
    }
    if paths.is_empty() {
        return true;
    }
    if with_keys {
        let mut keys = Vec::new();
        for (path, _) in &paths {
            if let Some(OwnedValue::Object(obj)) = owned_value_at(current, path) {
                for key in obj.keys() {
                    let mut member = path.clone();
                    member.push(MetaPathStep::Key(key.clone()));
                    keys.push((member, true));
                }
            }
        }
        paths.extend(keys);
    }

    // Every slot coerces its right-hand side to text first, never requiring
    // a string outright (live-verified against pinned yq: `.a style = 5` =>
    // `unknown style 5`, `.a style = true` => `unknown style true`, `.a
    // style = {}` => `unknown style {}` -- always coerced, then checked) -- see
    // `meta_rhs_text` for the right-hand sides that produce no text.
    let reports_before = sink.report_count();
    let mut texts = Vec::with_capacity(paths.len());
    if is_update {
        // `|=` binds `.` to each candidate's own current value -- not the
        // slot's old text (`a: 5 # x` + `.a line_comment |= . + "-suffix"`
        // => `# 5-suffix`, live-verified); a candidate the real evaluation
        // is about to create reads as `null` here, as it does there.
        for (path, on_key) in paths {
            // A key node's own value is its text (`|=` binds `.` to it).
            let candidate = match (on_key, path.last()) {
                (true, Some(MetaPathStep::Key(key))) => OwnedValue::String(key.as_str().into()),
                _ => owned_value_at(current, &path)
                    .cloned()
                    .unwrap_or(OwnedValue::Null),
            };
            let Some(s) = meta_rhs_text(&candidate, value, sink) else {
                return false;
            };
            if sink.report_count() != reports_before {
                return false;
            }
            texts.push((path, on_key, s));
        }
    } else {
        // `=` evaluates its right-hand side once, against the stage's own
        // input; a multi-output right-hand side keeps its first output
        // (`.a line_comment = ("x","y")` => `# x`, live-verified).
        let Some(s) = meta_rhs_text(current, value, sink) else {
            return false;
        };
        if sink.report_count() != reports_before {
            return false;
        }
        texts.extend(
            paths
                .into_iter()
                .map(|(path, on_key)| (path, on_key, s.clone())),
        );
    }

    // A key node and the document root take a text for a single target only (#2796). The entries
    // of a collection take it for several: each is judged against the comments the document held
    // before the assignment (`apply_set_entry`), which is what lets a head one target leaves on
    // the next key stand beside that key's own write.
    let single_target = texts.len() == 1;
    // Key nodes keep their comments on their own member, so several of them do not interact
    // (#6792); a key among value targets does (the next key's head is a value's head), which is
    // refused.
    let only_keys = texts.iter().all(|(_, on_key, _)| *on_key);
    let batch = out.len();
    for (path, on_key, s) in texts {
        // A key node's trailing comment is the key line's own, not the value's: only the
        // clearing form reaches it (#2796), through the same effect the other slots clear with.
        let slot = if on_key && matches!(slot, WritableSlot::LineComment) {
            WritableSlot::KeyLineComment
        } else {
            slot
        };
        let effect = match slot {
            WritableSlot::HeadComment
            | WritableSlot::FootComment
            | WritableSlot::Comments
            | WritableSlot::KeyLineComment => {
                // A key node takes a text (#2796): its head above the key, its line comment on the
                // key's line and its foot below the entry, which is what the entry's own lines are.
                if key_target && (single_target || only_keys) && on_key && !s.is_empty() {
                    let keyword = match slot {
                        WritableSlot::HeadComment => "head_comment",
                        WritableSlot::FootComment => "foot_comment",
                        WritableSlot::LineComment | WritableSlot::KeyLineComment => "line_comment",
                        _ => "comments",
                    };
                    let Some(text) = meta_comment_text(&s) else {
                        sink.report(
                            DiagStyle::Yq,
                            &EvalError::new(format!(
                                "{keyword} = ... is not yet supported for a text made of newlines \
                                 alone on a key node (#2796)"
                            )),
                            &no_location(),
                        );
                        return false;
                    };
                    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                    let head = matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments);
                    let foot = matches!(slot, WritableSlot::FootComment | WritableSlot::Comments);
                    let line = matches!(
                        slot,
                        WritableSlot::Comments
                            | WritableSlot::LineComment
                            | WritableSlot::KeyLineComment
                    );
                    out.push(ResolvedMetaWrite {
                        batch,
                        path,
                        on_key,
                        effect: MetaEffect::SetKey {
                            head: head.then(|| lines.clone()),
                            foot: foot.then_some(lines),
                            line: line.then_some(text),
                        },
                    });
                    continue;
                }
                // The document root takes a text (#2796): yq prints its head above the document
                // and its foot below, wherever the document's own entries put theirs. Any other
                // node's depends on go-yaml's emitter state.
                let text = meta_comment_text(&s);
                let sets_root = text.is_some()
                    && single_target
                    && !on_key
                    && path.is_empty()
                    && !matches!(slot, WritableSlot::KeyLineComment);
                if let (true, Some(text)) = (sets_root, text) {
                    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                    let head = matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments);
                    let foot = matches!(slot, WritableSlot::FootComment | WritableSlot::Comments);
                    out.push(ResolvedMetaWrite {
                        batch,
                        path,
                        on_key,
                        effect: MetaEffect::SetRoot {
                            head: head.then(|| lines.clone()),
                            foot: foot.then_some(lines),
                            line: matches!(slot, WritableSlot::Comments).then_some(text),
                        },
                    });
                    continue;
                }
                // A scalar mapping value or sequence item takes a text too (#2796); where it
                // lands, and whether the surrounding comments allow it, is decided against the
                // result's comment tree when the write is applied.
                let sets_entry = !s.is_empty()
                    && !on_key
                    && !path.is_empty()
                    && !matches!(slot, WritableSlot::KeyLineComment)
                    && meta_comment_text(&s).is_some()
                    && (scalar_entry_in_collection(current, &path)
                        || (matches!(slot, WritableSlot::HeadComment)
                            && container_entry_in_collection(current, &path)));
                if sets_entry {
                    let text = meta_comment_text(&s).unwrap_or_default();
                    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                    let head = matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments);
                    let foot = matches!(slot, WritableSlot::FootComment | WritableSlot::Comments);
                    out.push(ResolvedMetaWrite {
                        batch,
                        path,
                        on_key,
                        effect: MetaEffect::SetEntry {
                            head: head.then(|| lines.clone()),
                            foot: foot.then_some(lines),
                            line: matches!(slot, WritableSlot::Comments).then_some(text),
                        },
                    });
                    continue;
                }
                // Only the empty string clears. A text of newlines alone is not that: yq writes
                // blank comment lines for it, which `meta_comment_text` would trim to nothing.
                if !s.is_empty() {
                    // Only the clearing form is written so far (#2796): where yq prints a
                    // set head/foot comment depends on go-yaml's emitter state (a scalar
                    // value's head lands after its line, a container's foot after the next
                    // entry), which the emitter here does not model yet.
                    let (keyword, detail) = match slot {
                        WritableSlot::HeadComment => ("head_comment", ""),
                        WritableSlot::FootComment => ("foot_comment", ""),
                        WritableSlot::KeyLineComment => {
                            ("line_comment", " on a key node (`...` visits the keys too)")
                        }
                        _ => ("comments", ""),
                    };
                    let detail = if meta_comment_text(&s).is_none() {
                        // yq writes blank comment lines for it.
                        " made of newlines alone"
                    } else {
                        detail
                    };
                    sink.report(
                        DiagStyle::Yq,
                        &EvalError::new(format!(
                            "{keyword} = ... is not yet supported for a non-empty text{detail} \
                             (only the clearing form `{keyword} = \"\"`, #2796)"
                        )),
                        &no_location(),
                    );
                    return false;
                }
                MetaEffect::Clear {
                    head: matches!(slot, WritableSlot::HeadComment | WritableSlot::Comments),
                    line: matches!(slot, WritableSlot::Comments | WritableSlot::KeyLineComment),
                    foot: matches!(slot, WritableSlot::FootComment | WritableSlot::Comments),
                }
            }
            WritableSlot::Style => match validate_style(&s) {
                Some(style) => MetaEffect::Style(style),
                None => {
                    sink.report(
                        DiagStyle::Yq,
                        &EvalError::new(format!("unknown style {s}")),
                        &no_location(),
                    );
                    return false;
                }
            },
            WritableSlot::LineComment => MetaEffect::LineComment(meta_comment_text(&s)),
            WritableSlot::Tag => MetaEffect::Tag(s.clone()),
            WritableSlot::Anchor => match meta_anchor_name(&s) {
                Ok(name) => MetaEffect::Anchor(name),
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    return false;
                }
            },
            WritableSlot::Alias => match meta_alias_name(&s) {
                Ok(Some(name)) => MetaEffect::Alias(name),
                // An empty text leaves the node as it is, a leftover `*x` included.
                Ok(None) => continue,
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    return false;
                }
            },
        };
        out.push(ResolvedMetaWrite {
            batch,
            path,
            on_key,
            effect,
        });
    }
    true
}

/// [`comment_tree_at_path_mut`], but growing `tree` to reach a node the
/// value tree has and the comment tree doesn't yet (#798): the real
/// evaluation's `TARGET |= .` (see `eval_meta_assign`) creates a missing
/// `.a.b` as `a: {b: null}`, and the reconciled tree for that fresh value
/// stops at a leaf for `a` -- so a key step into a leaf makes it an
/// object, an index step into a leaf makes it an array, and a missing
/// field/element is added with empty metadata, exactly what the emitter
/// assumes for a node it has no metadata for. A genuine mismatch (a key
/// step into an array node, or the reverse) is still `None`.
fn comment_tree_at_path_or_create_mut<'t>(
    tree: &'t mut CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<&'t mut CommentTree> {
    let mut node = tree;
    for step in steps {
        if let CommentTree::Leaf(_) = node {
            let meta = node.take_meta();
            *node = match step {
                TreeStep::Key(_) => CommentTree::object(meta, IndexMap::new(), IndexMap::new()),
                TreeStep::Index(_) => CommentTree::array(meta, Vec::new()),
            };
        }
        node = match (node, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields
                .entry((*k).to_string())
                .or_insert_with(CommentTree::empty),
            (CommentTree::Array(_, items), TreeStep::Index(i)) => {
                if items.len() <= *i {
                    items.resize_with(*i + 1, CommentTree::empty);
                }
                &mut items[*i]
            }
            _ => return None,
        };
    }
    Some(node)
}

/// Apply every write from [`resolve_meta_assign_writes`] into one result
/// document, mutating each target's `NodeMeta` directly -- mirrors
/// `propagate_assign_alias_marks`'s own "mutate in place, never replace the
/// node wholesale" rule. `value` is needed alongside `tree` for the two
/// rules real yq decides by the target's *value*, both live-verified:
///
/// - a `line_comment` written onto a block-rendered container has no line
///   of its own: yq's encoder holds it and writes it on a later one
///   (`.a line_comment = "y"` on `a:\n  b: 1` / `c: 2` prints `c: 2 # y`,
///   #7235), which [`defer_held_line_comments`] places, and loses it when
///   nothing follows; a block root, and a scalar root, never render one,
///   while a flow or empty container keeps it on its one line
///   (`a: {b: 1} # y`, `a: [] # y`) -- the emitter's own
///   [`defers_to_own_block`] is exactly that split;
/// - `style = "double"`/`"single"` on a non-string scalar turns it into the
///   quoted string, see [`plain_scalar_text`].
///
/// A path that doesn't exist in this result (a later `del` in the pipe, or
/// a candidate the reconciled tree has no node for) is skipped.
fn apply_meta_assign_writes(
    writes: &[ResolvedMetaWrite],
    value: &mut OwnedValue,
    tree: &mut CommentTree,
) -> Result<(), EvalError> {
    // Paths a container head was written to earlier in this pipe: that head lives on the
    // container's first entry, which a clear of the container's own slot does not reach.
    let mut container_heads: Vec<&[MetaPathStep]> = Vec::new();
    // The comment tree as the assignment being applied found it (#2796): its targets are judged
    // against it, so a head one target leaves on the next entry is not that entry's own.
    let mut before_batch: Option<(usize, CommentTree)> = None;
    // Only an assignment that writes entries needs the snapshot, taken before its first write of
    // any kind (a key node's text, a clear) changes the tree.
    let entry_batches: Vec<usize> = writes
        .iter()
        .filter(|write| matches!(write.effect, MetaEffect::SetEntry { .. }))
        .map(|write| write.batch)
        .collect();
    for write in writes {
        if entry_batches.contains(&write.batch)
            && !matches!(&before_batch, Some((batch, _)) if *batch == write.batch)
        {
            before_batch = Some((write.batch, tree.clone()));
        }
        let steps: Vec<TreeStep<'_>> = write
            .path
            .iter()
            .map(|s| match s {
                MetaPathStep::Key(k) => TreeStep::Key(k.as_str()),
                MetaPathStep::Index(i) => TreeStep::Index(*i),
            })
            .collect();
        let Some(node_value) = owned_value_at_mut(value, &write.path) else {
            continue;
        };
        if let MetaEffect::Clear { head, .. } = write.effect {
            if head && !write.on_key && container_heads.contains(&write.path.as_slice()) {
                return Err(set_entry_unsupported(
                    "a head written to a mapping or sequence earlier in the same expression, then cleared",
                ));
            }
        }
        if let MetaEffect::Clear { head, line, foot } = write.effect {
            if head && write.path.is_empty() && !write.on_key {
                clear_first_entry_head_after_marker(tree, node_value);
            }
            apply_clear(write, &steps, tree, head, line, foot);
            continue;
        }
        if let MetaEffect::SetEntry { head, foot, line } = &write.effect {
            // A later stage can have replaced the scalar this was resolved against with a
            // container, or the reverse: only a head is placed for a non-empty container, and
            // only where yq prints it (above its first child, or above the sequence item).
            let container = match node_value {
                OwnedValue::Object(o) => Some(o.is_empty()),
                OwnedValue::Array(a) => Some(a.is_empty()),
                _ => None,
            };
            // The comment tree may still hold a leaf where a later stage built a container: grow
            // it to the first entry, which is where the head lands.
            let first_key = match node_value {
                OwnedValue::Object(o) => o.keys().next().cloned(),
                _ => None,
            };
            if container == Some(false) {
                let mut grown = steps.clone();
                match &first_key {
                    Some(key) => grown.push(TreeStep::Key(key.as_str())),
                    None => grown.push(TreeStep::Index(0)),
                }
                comment_tree_at_path_or_create_mut(tree, &grown);
            }
            if let Some(empty) = container {
                if empty || foot.is_some() || line.is_some() {
                    return Err(set_entry_unsupported(
                        "a foot or line comment on a mapping or sequence, or any text on an empty one",
                    ));
                }
            }
            if container == Some(false) && matches!(write.path.last(), Some(MetaPathStep::Key(_))) {
                container_heads.push(write.path.as_slice());
            }
            let Some((_, before)) = &before_batch else {
                return Err(set_entry_unsupported(
                    "the comments the assignment began with were not kept", // patchcov: coverage tolerate-line reason="unreachable: every batch with an entry write took its snapshot above (#2796)"
                ));
            };
            apply_set_entry(
                &steps,
                tree,
                before,
                container.is_some(),
                first_key.as_deref(),
                EntryText {
                    head: head.as_ref(),
                    foot: foot.as_ref(),
                    line: line.as_ref(),
                },
            )?;
            continue;
        }
        if let MetaEffect::SetKey { head, foot, line } = &write.effect {
            let scalar = !matches!(node_value, OwnedValue::Object(_) | OwnedValue::Array(_));
            apply_set_key(
                &steps,
                tree,
                scalar,
                head.as_ref(),
                foot.as_ref(),
                line.as_ref(),
            )?;
            continue;
        }
        let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) else {
            continue;
        };
        if let MetaEffect::SetRoot { head, foot, line } = &write.effect {
            // A scalar root prints no head or foot of its own through a write (yq: `42` stays `42`).
            if matches!(node_value, OwnedValue::Object(_) | OwnedValue::Array(_)) {
                if head.is_some() {
                    clear_first_entry_head_after_marker(tree, node_value);
                }
                let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) else {
                    continue;
                };
                let meta = node.meta();
                let new_head = head.clone().unwrap_or_else(|| meta.head_comment().to_vec());
                let new_foot = foot.clone().unwrap_or_else(|| meta.foot_comment().to_vec());
                let written = meta.with_head_foot(new_head, new_foot);
                // #6903: a head written to the root replaces the document's preamble, `---` too.
                *node.meta_mut() = if head.is_some() {
                    written.with_preamble(None)
                } else {
                    written
                };
                if line.is_some() && !defers_to_own_block(node_value, node) {
                    node.meta_mut().comment.clone_from(line);
                }
            } else if head.is_some() {
                // The head written is not printed, but it still replaces the document's header: yq's
                // `# a` / `---` / `5` with `. head_comment = "x"` is `5` (#7099).
                let meta = node.meta();
                *node.meta_mut() = meta
                    .with_head_foot(Vec::new(), meta.foot_comment().to_vec())
                    .with_preamble(None);
            }
            continue;
        }
        match &write.effect {
            // On a block container the comment is stored too: yq's encoder cannot write it on the
            // key's line, holds it, and writes it on a later one, which [`defer_held_line_comments`]
            // places (`.a line_comment = "x"` on `a:` / `  c: 1` / `b: 6` is `b: 6 # x`, #7235).
            MetaEffect::LineComment(text) => {
                node.meta_mut().comment.clone_from(text);
            }
            MetaEffect::Style(style) => {
                if matches!(*style, "double" | "single" | "literal" | "folded") {
                    // The text the node was written with (`~`, `0x1F`, `True`, #3028), else
                    // the value's own spelling.
                    let spelled = node
                        .meta()
                        .spelling()
                        .filter(|spelling| spelling_names_value(spelling, node_value))
                        .map(str::to_string);
                    if let Some(plain) = spelled.or_else(|| plain_scalar_text(node_value)) {
                        *node_value = OwnedValue::String(plain.into());
                    }
                }
                // #6909: go-yaml quotes a string whose plain spelling it reads as another type (a
                // timestamp, `1_000`), so clearing the style of a quoted one keeps its quotes.
                let keeps_quotes = style.is_empty()
                    && is_quoted_string_style(node.meta().style)
                    && matches!(&*node_value, OwnedValue::String(text)
                        if go_yaml_resolved_tag(text) != "!!str");
                node.meta_mut().style = if keeps_quotes { "double" } else { style };
            }
            MetaEffect::Anchor(name) => {
                node.meta_mut().anchor = name.clone().map(AnchorMark::Declares);
            }
            MetaEffect::Alias(name) => {
                node.meta_mut().anchor = Some(AnchorMark::Aliases(name.clone()));
            }
            MetaEffect::Tag(tag) => apply_tag(tag, node_value, node),
            // Handled above, before the node is borrowed.
            MetaEffect::Clear { .. }
            | MetaEffect::SetRoot { .. }
            | MetaEffect::SetEntry { .. }
            | MetaEffect::SetKey { .. } => {} // patchcov: coverage tolerate-line reason="unreachable: apply_meta_assign_writes handles every Clear, SetRoot, SetEntry and SetKey before reaching this match (#2796)"
        }
    }
    Ok(())
}

/// The scalar a string typed by a source `!!str` reads as once that tag is gone: what its text
/// resolves to (`"1"` is the integer `1`), or `None` for a string that stays one.
fn retype_from_text(text: &str) -> Option<OwnedValue> {
    match resolve_plain_sourced(text, false) {
        ResolvedScalar::Null => Some(OwnedValue::Null),
        ResolvedScalar::Bool(b) => Some(OwnedValue::Bool(b)),
        ResolvedScalar::Int(n) => Some(OwnedValue::Int(n)),
        ResolvedScalar::Float(f) => Some(OwnedValue::Float(f)),
        ResolvedScalar::Str => None,
    }
}

/// `NODE tag = TAG` (#2796), the way go-yaml's encoder treats a node whose tag was assigned:
/// the tag is written only if it differs from the one the node would get anyway, and `!!str`
/// on a scalar that would read back as another type quotes it (and types it a string, for the
/// rest of the pipe and for `-o json`).
///
/// For a scalar, the tag it resolves to is that of its text ([`go_yaml_resolved_tag`], whatever
/// its quoting: `'1'` with `!!int` stays `'1'`, untagged, as yq prints it); a node already
/// quoted needs no `!!str`. A tag that does not start with `!` is written in the verbatim form
/// `!<tag>`. An empty text clears the tag. Every row is captured from yq v4.53.3.
fn apply_tag(tag: &str, value: &mut OwnedValue, node: &mut CommentTree) {
    let current = node.meta().clone();
    // A tag written in the source keeps go-yaml's tagged style when the tag is replaced, so the
    // new one is written even where it is the scalar's own (`a: !!str 1` with `!!int` is
    // `a: !!int 1`); an empty text clears it, and the scalar reads as what its text says again.
    // A plain `<<` carries the `!!merge` tag YAML resolves it to (#5833), which yq replaces as it
    // would no tag at all (`a: <<` with `!!str` is `a: "<<"`).
    let implicit_merge = current.tag() == Some("!!merge")
        && current.style.is_empty()
        && matches!(&*value, OwnedValue::String(s) if s.as_ref() == "<<");
    let source_tagged = current.tag().is_some() && !implicit_merge;
    // Cleared, or set to the `!!merge` it resolves to, a plain `<<` is the merge scalar again, which
    // is written behind its tag: yq writes `!!merge <<` and `<<`, which read back alike, and an
    // untagged `<<` here is a computed string, written quoted.
    if (tag.is_empty() || tag == "!!merge")
        && matches!(current.style, "" | "tagged")
        && matches!(&*value, OwnedValue::String(s) if s.as_ref() == "<<")
    {
        *node.meta_mut() = current.with_tag(Some("!!merge".to_string()));
        return;
    }
    let explicit_text = |tag: &str| {
        if tag.starts_with('!') {
            tag.to_string()
        } else {
            format!("!<{tag}>")
        }
    };
    if tag.is_empty() {
        if source_tagged {
            if let Some(typed) = match &*value {
                OwnedValue::String(text) => retype_from_text(text),
                _ => None,
            } {
                *value = typed;
            }
        }
        *node.meta_mut() = current.with_tag(None);
        return;
    }
    let natural = match &*value {
        OwnedValue::Object(_) => "!!map",
        OwnedValue::Array(_) => "!!seq",
        scalar => {
            let spelled = current
                .spelling()
                .filter(|spelling| spelling_names_value(spelling, scalar))
                .map(str::to_string);
            let text = match scalar {
                OwnedValue::String(s) => Some(s.to_string()),
                other => spelled.or_else(|| plain_scalar_text(other)),
            };
            let quoted = is_quoted_string_style(current.style)
                || matches!(current.style, "literal" | "folded");
            let resolved = text.as_deref().map_or("!!str", go_yaml_resolved_tag);
            if tag == "!!str" {
                if let Some(text) = text {
                    let needs_quotes = !quoted && resolved != "!!str" && !source_tagged;
                    if needs_quotes {
                        // forceQuoting: the text reads back as another type, so it is quoted.
                        node.meta_mut().style = "double";
                    }
                    *value = OwnedValue::String(text.into());
                }
                *node.meta_mut() = node.meta().with_tag(source_tagged.then(|| tag.to_string()));
                return;
            }
            // Any other tag leaves the text alone; a string typed by a source `!!str` is the
            // type its tag now says.
            if let (true, OwnedValue::String(text)) = (source_tagged, scalar) {
                if let Some(typed) = retype_from_text(text) {
                    *value = typed;
                }
            }
            resolved
        }
    };
    let explicit = (source_tagged || tag != natural).then(|| explicit_text(tag));
    *node.meta_mut() = current.with_tag(explicit);
}

/// Whether `path` addresses a scalar that is a value of a mapping or an item of a sequence in
/// `root` (#2796): the only inner nodes a text write is modelled for.
fn scalar_entry_in_collection(root: &OwnedValue, path: &[MetaPathStep]) -> bool {
    let Some((last, parent_path)) = path.split_last() else {
        return false;
    };
    let target_is_scalar = matches!(
        owned_value_at(root, path),
        Some(v) if !matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_))
    );
    target_is_scalar
        && matches!(
            (owned_value_at(root, parent_path), last),
            (Some(OwnedValue::Object(_)), MetaPathStep::Key(_))
                | (Some(OwnedValue::Array(_)), MetaPathStep::Index(_))
        )
}

/// Whether `path` addresses a non-empty mapping or sequence that is a value of a mapping or an
/// item of a sequence in `root` (#2796): a head can be written to one (the foot cannot).
fn container_entry_in_collection(root: &OwnedValue, path: &[MetaPathStep]) -> bool {
    let Some((last, parent_path)) = path.split_last() else {
        return false;
    };
    let non_empty_container = match owned_value_at(root, path) {
        Some(OwnedValue::Object(o)) => !o.is_empty(),
        Some(OwnedValue::Array(a)) => !a.is_empty(),
        _ => false,
    };
    non_empty_container
        && matches!(
            (owned_value_at(root, parent_path), last),
            (Some(OwnedValue::Object(_)), MetaPathStep::Key(_))
                | (Some(OwnedValue::Array(_)), MetaPathStep::Index(_))
        )
}

/// The refusal for a text write the comment tree cannot place exactly.
fn set_entry_unsupported(why: &str) -> EvalError {
    EvalError::new(format!(
        "head_comment/foot_comment/comments = ... is not yet supported here: {why} (#2796)"
    ))
}

/// Whether every collection from the root down to `parent_steps` is block style, `Err` if one is
/// flow (#2796: a flow collection prints its comments differently), `Ok(false)` if the path is not
/// in the tree at all.
fn block_ancestors(tree: &CommentTree, parent_steps: &[TreeStep<'_>]) -> Result<bool, EvalError> {
    let flow = || set_entry_unsupported("the collection is written in flow style");
    let mut ancestor = tree;
    if ancestor.style() == "flow" {
        return Err(flow());
    }
    for step in parent_steps {
        let next = match (ancestor, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get(*k),
            (CommentTree::Array(_, items), TreeStep::Index(i)) => items.get(*i),
            _ => None,
        };
        let Some(next) = next else {
            return Ok(false);
        };
        if next.style() == "flow" {
            return Err(flow());
        }
        ancestor = next;
    }
    Ok(true)
}

/// The texts one entry write sets (#2796): a head, a foot and a line comment, each only when the
/// slot is written.
struct EntryText<'a> {
    head: Option<&'a Vec<String>>,
    foot: Option<&'a Vec<String>>,
    line: Option<&'a String>,
}

/// Apply a text write to a scalar mapping value or sequence item (`.a.b head_comment = "x"`,
/// #2796), or refuse it.
///
/// yq does not print such a comment above or below the node. go-yaml's emitter keeps one
/// pending slot per kind and flushes it at the next event that processes it, so, in a block
/// collection (all measured against pinned v4.53.3, every rule below):
///
/// - a **mapping value's head** waits for the next key: it prints just above it, at its indent,
///   unless that key has a head of its own, which replaces it (the write is then lost); after
///   the *last* value it prints below the entry, at the entry's indent;
/// - a **mapping value's foot** prints below the entry followed by a blank line, except after
///   the last entry, where there is none;
/// - a **sequence item's head** prints above the item; its foot below, with the same blank
///   line rule;
/// - `comments` is all three: the line comment, then the foot, then the head (so `a: 1 # x`,
///   `# x`, a blank, `# x`, `b:`), and after a last entry head, a blank and foot.
///
/// Where those lines belong in this tree is the entry-level head and foot of the member (what
/// `# mid` above `b:` is): the next member's head for a value head, this member's foot for the
/// rest. Any head or foot already on the members involved is refused instead of merged: the
/// order yq flushes them in is not modelled. So is anything under a flow collection.
fn apply_set_entry(
    steps: &[TreeStep<'_>],
    tree: &mut CommentTree,
    before: &CommentTree,
    container: bool,
    first_key: Option<&str>,
    text: EntryText<'_>,
) -> Result<(), EvalError> {
    let EntryText { head, foot, line } = text;
    let Some((last, parent_steps)) = steps.split_last() else {
        return Ok(());
    };
    if !block_ancestors(tree, parent_steps)? {
        return Ok(());
    }
    let Some(parent) = comment_tree_at_path_or_create_mut(tree, parent_steps) else {
        return Ok(());
    };
    let owns_lines = |node: &CommentTree| {
        !node.meta().head_comment().is_empty() || !node.meta().foot_comment().is_empty()
    };
    let lines_of = |head: Option<&Vec<String>>, foot: Option<&Vec<String>>, last_entry: bool| {
        // After the last member a head and a foot are separated by a blank line.
        let mut out = Vec::new();
        if last_entry {
            if let Some(head) = head {
                out.extend(head.iter().cloned());
            }
            if head.is_some() && foot.is_some() {
                out.push(String::new());
            }
            if let Some(foot) = foot {
                out.extend(foot.iter().cloned());
            }
        } else if let Some(foot) = foot {
            // The blank line after a non-last foot is `join_block_entries`'s.
            out.extend(foot.iter().cloned());
        }
        out
    };
    // Either kind of collection reduces to "the members, in order" and which one is the target.
    let (members, index): (Vec<&mut CommentTree>, usize) = match (parent, last) {
        (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => {
            let Some(index) = fields.get_index_of(*k) else {
                return Ok(());
            };
            (fields.values_mut().collect(), index)
        }
        (CommentTree::Array(_, items), TreeStep::Index(i)) => (items.iter_mut().collect(), *i),
        _ => return Ok(()),
    };
    let is_map = matches!(last, TreeStep::Key(_));
    let count = members.len();
    if index >= count {
        return Ok(());
    }
    let last_entry = index + 1 == count;
    let mut members = members;
    if container && members[index].style() == "flow" {
        return Err(set_entry_unsupported(
            "the collection is written in flow style",
        ));
    }
    if container && matches!(members[index].meta().anchor, Some(AnchorMark::Aliases(_))) {
        return Err(set_entry_unsupported(
            "the collection is an alias (yq prints the head after the alias line)",
        ));
    }
    if container && is_map {
        // A mapping value that is itself a collection: its head waits for the first key inside
        // it, which prints it just above at that key's indent (a head that key owns wins).
        debug_assert!(
            foot.is_none() && line.is_none(),
            "a container takes only a head: the caller refuses its foot and line comment"
        );
        let first = match &mut *members[index] {
            CommentTree::Object(_, fields, _) => first_key.and_then(|key| fields.get_mut(key)),
            CommentTree::Array(_, items) => items.first_mut(),
            CommentTree::Leaf(_) | CommentTree::Silent(_) => None,
        };
        let Some(first) = first else {
            return Err(set_entry_unsupported(
                "the collection's first entry has no comment node",
            )); // patchcov: coverage tolerate-line reason="unreachable: the caller grew the comment tree to the value's first entry (#2796)"
        };
        if !first.meta().head_comment().is_empty() {
            return Err(set_entry_unsupported(
                "the first entry already has head comment lines (in the document or from an earlier write)",
            ));
        }
        if let Some(head) = head {
            let meta = first.meta();
            *first.meta_mut() = meta.with_head_foot(head.clone(), meta.foot_comment().to_vec());
        }
        return Ok(());
    }
    // What each member of the parent held when this assignment began: lines a target of the same
    // assignment deposited are not what yq's emitter would find there.
    let held_before = |at: usize| {
        match comment_tree_at_path(before, parent_steps) {
            Some(CommentTree::Object(_, fields, _)) => fields.get_index(at).map(|(_, node)| node),
            Some(CommentTree::Array(_, items)) => items.get(at),
            _ => None,
        }
        .is_some_and(owns_lines)
    };
    if held_before(index) {
        return Err(set_entry_unsupported(
            "the node already has head or foot comment lines (in the document or from an earlier write)",
        ));
    }
    // A sequence item that is a collection takes only a head, which never touches the next entry.
    if !container && !last_entry && held_before(index + 1) {
        return Err(set_entry_unsupported(
            "the next entry already has head or foot comment lines (in the document or from an earlier write)",
        ));
    }
    if let Some(line) = line {
        members[index].meta_mut().comment = Some(line.clone());
    }
    let (set_head, set_foot) = (head, foot);
    if is_map {
        // A mapping value's head is the next key's, or trails the last entry.
        let own_foot = if last_entry {
            lines_of(set_head, set_foot, true)
        } else {
            if let Some(head) = set_head {
                let next = members[index + 1].meta();
                *members[index + 1].meta_mut() = next.with_head_foot(head.clone(), Vec::new());
            }
            lines_of(None, set_foot, false)
        };
        if !own_foot.is_empty() {
            // Keeping the head a target before this one left here, as the next key's.
            let meta = members[index].meta();
            *members[index].meta_mut() =
                meta.with_head_foot(meta.head_comment().to_vec(), own_foot);
        }
    } else {
        // A sequence item's head is its own, above it.
        let own_head = set_head.cloned().unwrap_or_default();
        let own_foot = lines_of(None, set_foot, last_entry);
        let meta = members[index].meta();
        *members[index].meta_mut() = meta.with_head_foot(own_head, own_foot);
    }
    Ok(())
}

/// Apply a text write to a mapping key node (`(.a | key) head_comment = "x"`, #2796), or refuse
/// it.
///
/// yq keeps the comments above and below an entry on its key, so this is the natural place for
/// them, and the tree stores them as the member's own head and foot lines: the head goes above
/// the key (replacing what was there: `# mid` above `b:` is `b`'s head), the foot below the entry
/// (the blank line after a non-last foot is the joiner's), and a line comment on the key's line,
/// which for a scalar value is the value's own. Measured against pinned v4.53.3 on the same
/// shapes as [`apply_set_entry`]. Refused rather than merged: a foot or a line comment already
/// there (go-yaml prints a key's line comment on a later line when the value has one), a line
/// comment on a container value (a different slot), and anything under a flow collection.
fn apply_set_key(
    steps: &[TreeStep<'_>],
    tree: &mut CommentTree,
    scalar_value: bool,
    head: Option<&Vec<String>>,
    foot: Option<&Vec<String>>,
    line: Option<&String>,
) -> Result<(), EvalError> {
    let Some((TreeStep::Key(key), parent_steps)) = steps.split_last() else {
        return Ok(());
    };
    if !block_ancestors(tree, parent_steps)? {
        return Ok(());
    }
    // The write may name a member the value tree only gained from the real evaluation (`(.z.y |
    // key) ...` on a document without `z`): grow the comment tree to it.
    comment_tree_at_path_or_create_mut(tree, steps);
    let Some(CommentTree::Object(_, fields, _)) =
        comment_tree_at_path_or_create_mut(tree, parent_steps)
    else {
        return Ok(());
    };
    let Some(member) = fields.get_mut(*key) else {
        return Ok(()); // patchcov: coverage tolerate-line reason="unreachable: the member was grown just above, so the parent object has it (#2796)"
    };
    if foot.is_some() && !member.meta().foot_comment().is_empty() {
        return Err(set_entry_unsupported(
            "the key already has foot comment lines",
        ));
    }
    if line.is_some() {
        if !scalar_value {
            return Err(set_entry_unsupported(
                "a line comment on the key of a mapping or sequence value",
            ));
        }
        if member.meta().comment.is_some() {
            return Err(set_entry_unsupported(
                "the entry already has a line comment",
            ));
        }
        member.meta_mut().comment = line.cloned();
    }
    let meta = member.meta();
    let new_head = head
        .cloned()
        .unwrap_or_else(|| meta.head_comment().to_vec());
    let new_foot = foot
        .cloned()
        .unwrap_or_else(|| meta.foot_comment().to_vec());
    *member.meta_mut() = meta.with_head_foot(new_head, new_foot);
    Ok(())
}

/// Apply a clearing write (`head_comment = ""`, `foot_comment = ""`, `comments = ""`, #2796).
///
/// yq keeps a standalone comment on the node it sits next to: the comment lines above `b:`
/// in a mapping belong to the *key* node `b`, and the ones above a sequence item to the item
/// itself. This comment tree stores them on the member's own [`NodeMeta`] either way, so what
/// a write clears depends on which node it addresses:
///
/// - a key node (`...` only) clears the member's head/foot lines and its key-line comment;
/// - a value node clears its trailing line comment, and its head/foot lines only where the
///   value *is* the node those lines belong to in yq: the document root and a sequence item.
///   A mapping value's lines are its key's, which `.a head_comment = ""` leaves alone
///   (live-verified against pinned v4.53.3 on `# mid\nb:` and `# inner\n  c: 2`).
fn apply_clear(
    write: &ResolvedMetaWrite,
    steps: &[TreeStep<'_>],
    tree: &mut CommentTree,
    head: bool,
    line: bool,
    foot: bool,
) {
    if write.on_key {
        let Some((TreeStep::Key(key), parent_steps)) = steps.split_last() else {
            return; // patchcov: coverage tolerate-line reason="unreachable: a key-node write is only built for a member (resolve_one_meta_assign pushes `path` + Key(member)), so its last step is always a Key (#2796)"
        };
        let Some(parent) = comment_tree_at_path_or_create_mut(tree, parent_steps) else {
            return; // patchcov: coverage tolerate-line reason="unreachable: the parent path is a candidate of the same path(..) walk and the value tree has it, so the comment tree is grown to it (#2796)"
        };
        if line {
            parent.clear_key_comment(key);
        }
        if head || foot {
            if let CommentTree::Object(_, fields, _) = parent {
                if let Some(member) = fields.get_mut(*key) {
                    clear_head_foot(member, head, foot);
                }
            }
        }
        return;
    }
    let Some(node) = comment_tree_at_path_or_create_mut(tree, steps) else {
        return;
    };
    if line {
        node.meta_mut().comment = None;
    }
    let owns_lines = matches!(steps.last(), None | Some(TreeStep::Index(_)));
    if (head || foot) && owns_lines {
        clear_head_foot(node, head, foot);
    }
}

/// #6903: the comments a first document writes after its `---` marker are its first entry's head in
/// the comment tree, and yq's head comment of the root. A write to the root's head replaces them
/// with the marker, so they go too; a document with no marker has nothing here.
fn clear_first_entry_head_after_marker(tree: &mut CommentTree, root: &OwnedValue) {
    if tree.meta().preamble().is_none() {
        return;
    }
    let first = match root {
        OwnedValue::Object(object) => object.keys().next().map(|key| TreeStep::Key(key.as_str())),
        OwnedValue::Array(items) if !items.is_empty() => Some(TreeStep::Index(0)),
        _ => None,
    };
    if let Some(first) = first {
        if let Some(entry) = comment_tree_at_path_or_create_mut(tree, &[first]) {
            clear_head_foot(entry, true, false);
        }
    }
}

/// Drop the standalone head and/or foot lines of `node`, keeping everything else.
fn clear_head_foot(node: &mut CommentTree, head: bool, foot: bool) {
    let meta = node.meta();
    let kept_head = if head {
        Vec::new()
    } else {
        meta.head_comment().to_vec()
    };
    let kept_foot = if foot {
        Vec::new()
    } else {
        meta.foot_comment().to_vec()
    };
    // #6903: a first document's `---` marker and the comments around it are yq's head comment of
    // its root, so a write to the head replaces them, marker included.
    let written = if head {
        meta.with_head_foot(kept_head, kept_foot)
            .with_preamble(None)
    } else {
        meta.with_head_foot(kept_head, kept_foot)
    };
    *node.meta_mut() = written;
}

/// The top-level pipe stages of `expr`, looking through a parenthesised pipe only.
fn flatten_plain_pipe<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Pipe(stages) => stages.iter().for_each(|s| flatten_plain_pipe(s, out)),
        Expr::Paren(inner) if matches!(**inner, Expr::Pipe(_)) => flatten_plain_pipe(inner, out),
        other => out.push(other),
    }
}

/// `parts` as one expression: the stage itself, or the pipe of them.
fn pipe_of(parts: &[&Expr]) -> Expr {
    match parts {
        [one] => (*one).clone(),
        many => Expr::Pipe(many.iter().map(|e| (*e).clone()).collect()),
    }
}

/// `expr` as a write followed by a *static navigation* tail (`.a.b = "y" | .a`), split into the
/// write prefix, the tail, and the [`TreeStep`] path the tail walks (#2706); `None` for any other
/// shape.
///
/// Only a top-level pipe qualifies, and only when the longest tail of stages that
/// [`static_nav_steps`] accepts is non-empty and what remains is itself a presentation-preserving
/// write ([`is_alias_sensitive_assign`]): a tail with no write in front of it is a plain read,
/// which the cursor path already answers with the source's presentation, and a navigation in the
/// *middle* of the pipe (`.a.b = "y" | .a | .f = 2`) stays on today's route.
fn split_trailing_static_nav(expr: &Expr) -> Option<(Expr, Expr, Vec<TreeStep<'_>>)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let split = stages
        .iter()
        .rposition(|stage| static_nav_steps(stage).is_none())?
        + 1;
    if split == stages.len() {
        return None;
    }
    let (head, tail) = stages.split_at(split);
    let prefix = pipe_of(head);
    if !is_alias_sensitive_assign(&prefix) {
        return None;
    }
    let steps = tail
        .iter()
        .map(|stage| static_nav_steps(stage))
        .collect::<Option<Vec<_>>>()?
        .concat();
    Some((prefix, pipe_of(tail), steps))
}

/// `expr` as a *static navigation* followed by a pipeline that holds a write
/// (`.a.b | .c line_comment = "x"`, `.a | .b = 5`), split into the navigation and the rest
/// (#2679, #5286); `None` for any other shape.
///
/// A static navigation (`.a`, `.a.b`, `.[0]`, see [`static_nav_steps`]) answers one node, so the
/// rest of the pipe is the same query run on that node as its own document: it has the
/// presentation tree of the navigated subtree, which is what the write pass needs and the whole
/// document's route cannot give it (`is_alias_sensitive_assign` takes no navigation stage).
/// The rest must itself be a presentation-preserving write.
fn split_leading_static_nav(expr: &Expr) -> Option<(Expr, Expr, Vec<TreeStep<'_>>)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let lead = stages
        .iter()
        .take_while(|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()))
        .count();
    if lead == 0 || lead == stages.len() {
        return None;
    }
    let (nav, rest) = stages.split_at(lead);
    let rest = pipe_of(rest);
    if !holds_write(&rest) {
        return None;
    }
    // A metadata write that is not a pipe stage of the rest (inside another write's right side,
    // say) is the refusal's to report, not this route's.
    let mut stages = Vec::new();
    flatten_pipe_stages(&rest, &mut stages);
    if reachable_meta_assigns(&stages) != count_meta_assigns(&rest) {
        return None;
    }
    // What a write reads of the node it is on (`key`, `path`, `parent`, `line`, a comment) is
    // answered from the node's place in the document, which the navigated snapshot has not got.
    if reads_node_context(&rest) || !is_alias_sensitive_assign(&rest) {
        return None;
    }
    let steps = nav
        .iter()
        .filter_map(|stage| static_nav_steps(stage))
        .flatten()
        .collect();
    Some((pipe_of(nav), rest, steps))
}

/// Whether `expr` is `key` (parentheses allowed).
fn is_key_stage(expr: &Expr) -> bool {
    let mut expr = expr;
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    matches!(expr, Expr::Builtin(Builtin::Key))
}

/// `expr` as a non-empty static navigation followed by one last stage (parentheses removed),
/// the shape both key-listing routes of #5450 start from; `None` for any other.
fn split_static_nav_then_last(expr: &Expr) -> Option<(Vec<&Expr>, &Expr)> {
    split_last_stage(expr).filter(|(nav, _)| !nav.is_empty() && all_static_nav(nav))
}

/// `expr`'s plain-pipe stages before its last one, and the last one with its parentheses taken
/// off: the split [`split_static_nav_then_last`] and [`split_static_nav_then`] (#6986) share.
fn split_last_stage(expr: &Expr) -> Option<(Vec<&Expr>, &Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut last = stages.pop()?;
    while let Expr::Paren(inner) = last {
        last = inner;
    }
    Some((stages, last))
}

/// Whether every one of `stages` is a static navigation of at least one step.
fn all_static_nav(stages: &[&Expr]) -> bool {
    stages
        .iter()
        .all(|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()))
}

/// `expr` as a *static navigation* followed by `map(key)`, split into the navigation and the
/// `map(key)` (#5450); `None` for any other shape.
///
/// `map(key)` lists the keys *of the navigated node's members*, which are the same on the node run
/// as its own document, so the navigation can be taken with the cursor and the listing run on what
/// it reaches: the key nodes then keep the quoting, `~` spelling and anchor they were written with,
/// which the path-context walk behind the navigation (it holds owned values) does not. `.a | key`
/// and the other reads of the node's own place are not this shape.
fn split_leading_static_nav_map_key(expr: &Expr) -> Option<(Expr, Expr)> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    let Expr::Builtin(Builtin::Map(body)) = last else {
        return None;
    };
    is_key_stage(body).then(|| (pipe_of(&nav), last.clone()))
}

/// `NAV | [.[] | key]` as `[NAV | .[] | key]` for a static navigation `NAV` (#5450): the same
/// listing, with the navigation inside the array, where the cursor reaches the key nodes and they
/// keep the quoting, `~` spelling and anchor they were written with (`[.a[] | key]` already does).
/// The walk behind a navigation in front of a path-context read holds owned values, where the key
/// is its text. `None` for any other shape.
fn fold_nav_into_key_array(expr: &Expr) -> Option<Expr> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    let Expr::Array(inner) = last else {
        return None;
    };
    let mut parts = Vec::new();
    flatten_plain_pipe(inner, &mut parts);
    let [Expr::Iterate, key] = parts.as_slice() else {
        return None;
    };
    if !is_key_stage(key) {
        return None;
    }
    let mut folded: Vec<Expr> = nav.iter().map(|stage| (*stage).clone()).collect();
    folded.push(Expr::Iterate);
    folded.push((*key).clone());
    Some(Expr::array(Expr::Pipe(folded.into())))
}

/// Whether `expr` writes anything: an assignment of any kind, a metadata write, `del`,
/// `setpath`, `delpaths` or `sort_keys(f)` (#2679, #5286). A navigation followed by a plain read
/// is answered by the cursor with the source's own presentation and takes no part in this.
fn holds_write(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| match e {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. } => true,
        Expr::Builtin(b) => matches!(
            b,
            Builtin::Del(_) | Builtin::SetPath(..) | Builtin::DelPaths(_) | Builtin::SortKeys(_)
        ),
        _ => false,
    })
}

/// Whether `expr` asks a node about where it sits or what presentation it carries (#2679): its
/// key, path, parent, position, or its comment, style, anchor or tag. A metadata write resolved
/// on a navigated node cannot answer these, so a write behind a navigation that uses one stays
/// refused instead of printing the wrong text.
fn reads_node_context(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Path(_)
                | Builtin::PathNoArg
                | Builtin::Paths
                | Builtin::PathsFilter(_)
                | Builtin::LeafPaths
                | Builtin::Parent
                | Builtin::ParentN(_)
                | Builtin::Key
                | Builtin::Line
                | Builtin::Column
                | Builtin::DocumentIndex
                | Builtin::FileIndex
                | Builtin::Filename
                | Builtin::InputLineNumber
                | Builtin::Tag
                | Builtin::Anchor
                | Builtin::Alias
                | Builtin::Style
                | Builtin::LineComment
                | Builtin::HeadComment
                | Builtin::FootComment
        )
    })
}

/// The node `steps` reach in `value`, with the presentation tree of that node, as a result of
/// navigating to it prints it: a mapping value shows neither the standalone comments above and
/// below it (they print with its key), and a scalar has none of its own either.
/// `None` when the document has no such node.
fn descend_value_and_tree(
    value: &OwnedValue,
    tree: &CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<(OwnedValue, CommentTree)> {
    let node = owned_value_at(value, &meta_path_of(steps))?;
    let mut sub = steps
        .iter()
        .fold(tree, |node, step| match step {
            TreeStep::Key(k) => node.field(k),
            TreeStep::Index(i) => node.at_index(*i),
        })
        .clone();
    if matches!(steps.last(), Some(TreeStep::Key(_))) {
        *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
    }
    if !matches!(node, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        // The standalone lines around a scalar belong to its parent; its spelling (`~`) and its
        // own trailing comment stay, for the write to build on (the result drops the style, #852).
        *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
    }
    Some((node.clone(), sub))
}

/// `steps` as the owned [`MetaPathStep`] path [`owned_value_at`] walks.
fn meta_path_of(steps: &[TreeStep<'_>]) -> Vec<MetaPathStep> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(k) => MetaPathStep::Key((*k).to_string()),
            TreeStep::Index(i) => MetaPathStep::Index(*i),
        })
        .collect()
}

/// [`evaluate_yaml_cursor_core`], except that a write followed by a static navigation
/// (`.a.b = "y" | .a`) keeps the presentation the write did not touch (#2706).
///
/// The core builds its presentation snapshot and reconciles it only for a *whole-document*
/// write, so a trailing navigation used to leave the result with an empty tree: no comment,
/// anchor or style survived. Here the write prefix runs through the core unchanged, and each of
/// its documents is then navigated by the tail's static steps, value and tree together. A path
/// the document lacks falls back to the evaluator the pipe would have fed the stage through (so
/// an absent key is still `null` and a key under a scalar still yields nothing) with the empty
/// tree it had before.
fn evaluate_yaml_cursor<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Vec<ResultWithComments>> {
    // #6950: a write materializes the document, and the cursor that answers `document_index` is
    // gone with it; yq stamps the number on the node, so it is carried as the ambient origin's.
    // Only a filter that reads it pays for the number: finding it builds the stream's table of
    // document starts (#4871), which a plain read of a large stream otherwise never needs.
    let _document_scope = jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::DocumentIndex))
        .then(|| {
            cursor
                .document_index()
                .and_then(jq::enter_document_index_scope)
        })
        .flatten();
    // #8020: what this document holds that the owned value reads differently than yq, for a write
    // or `del()` whose target selects or descends: the evaluator's reader-tail rewrite and the
    // cursor resolution below both decline a condition, or a `..`, only where the document can
    // make it answer differently. Only the parts some condition consults are measured, and the
    // spelled-scalar walk reads every value, so a `select(.score < 100)` pays for neither; a part
    // not measured stays assumed present, so a read the count missed refuses rather than deletes.
    let _owned_shape = owned_shape_needs(expr).map(|needs| {
        jq::yq_owned_document::enter(jq::OwnedDocumentShape::measured(
            needs,
            || cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor),
            |bools, nulls| succinctly::yaml::holds_spelled_scalars(cursor, bools, nulls),
        ))
    });
    evaluate_yaml_cursor_in_document(cursor, expr, sink, need_comments, strip_style, sort_keys)
}

/// Which parts of the document's [`jq::OwnedDocumentShape`] a write or `del()` in `expr` can
/// consult (#8020): the parts the `select` and `if` conditions of its target read
/// ([`jq::yq_condition_shape_needs`]), and the alias half for a `..` there. Only a target the shape
/// is asked about counts: one with a node reader or a deriving stage (`.[] | select(. == "x") |
/// line`, `tostring`), or one that selects by node metadata, `eval` or a `def` call, which the
/// cursor resolution takes. `None` for a program with none, or whose such targets consult neither
/// part, which then measures nothing: `(.[] | select(.x > 1)).y = 1` pays for no walk.
fn owned_shape_needs(expr: &Expr) -> Option<jq::OwnedDocumentShape> {
    fn asks_about_shape(target: &Expr) -> bool {
        jq::walk::uses_cursor_metadata_builtins(target)
            || jq::walk::any_subexpr(target, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(
                        Builtin::Tag
                            | Builtin::Type
                            | Builtin::PathNoArg
                            | Builtin::Key
                            | Builtin::ToString
                            | Builtin::Length
                            | Builtin::ToJson
                            | Builtin::EvalExpr(..)
                            | Builtin::Load(..)
                    ) | Expr::Not
                        | Expr::Format(_)
                        | Expr::FuncCall { .. }
                        | Expr::DefCall { .. }
                ) || matches!(e, Expr::Builtin(b) if is_node_metadata_slot(b))
            })
    }
    let mut needs = jq::OwnedDocumentShape {
        aliases_or_merge_keys: false,
        spelled_bools: false,
        spelled_nulls: false,
    };
    let mut add = |target: &Expr| {
        if !asks_about_shape(target) {
            return;
        }
        jq::walk::any_subexpr(target, &mut |e| {
            match e {
                Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                    let more = jq::yq_condition_shape_needs(cond);
                    needs.aliases_or_merge_keys |= more.aliases_or_merge_keys;
                    needs.spelled_bools |= more.spelled_bools;
                    needs.spelled_nulls |= more.spelled_nulls;
                }
                Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => {
                    needs.aliases_or_merge_keys = true;
                }
                _ => {}
            }
            false
        });
    };
    jq::walk::any_subexpr(expr, &mut |e| {
        match e {
            Expr::Builtin(Builtin::Del(target))
            | Expr::Assign { path: target, .. }
            | Expr::Update { path: target, .. }
            | Expr::CompoundAssign { path: target, .. }
            | Expr::AlternativeAssign { path: target, .. }
            | Expr::MetaAssign { target, .. } => add(target),
            _ => {}
        }
        false
    });
    (needs.aliases_or_merge_keys || needs.spelled_bools || needs.spelled_nulls).then_some(needs)
}

/// [`evaluate_yaml_cursor`] inside the document scope it installs.
fn evaluate_yaml_cursor_in_document<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Vec<ResultWithComments>> {
    if let Some(resolved) = resolve_metadata_write_targets(cursor, expr) {
        return evaluate_yaml_cursor_in_document(
            cursor,
            &resolved,
            sink,
            need_comments,
            strip_style,
            sort_keys,
        );
    }
    // #6877: a reorder of a flow-style sequence, answered through its write form so the node keeps
    // the flow style and the comments yq keeps when it reorders it in place.
    if need_comments {
        if let Some(written) = reorder_read_as_write(cursor, expr) {
            return evaluate_yaml_cursor_in_document(
                cursor,
                &written,
                sink,
                need_comments,
                strip_style,
                sort_keys,
            );
        }
    }
    // The key nodes of a mapping behind a static navigation (`.a | map(key)`, #5450): the listing
    // on the navigated node, run as the document it is, so each key keeps its presentation.
    // (`.a | [.[] | key]` is folded into `[.a[] | key]` once, where the program is built.)
    if let Some((nav, listing)) = split_leading_static_nav_map_key(expr) {
        if let GenericResult::OneCursor(navigated) =
            eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
        {
            if matches!(navigated.value(), YamlValue::Mapping(m) if !m.is_empty()) {
                return evaluate_yaml_cursor_core(
                    navigated,
                    &listing,
                    sink,
                    need_comments,
                    strip_style,
                    sort_keys,
                    CoreRoute::printed(None),
                );
            }
        }
    }
    // A write behind a static navigation (#2679 for a metadata write, #5286 for any other) is the
    // write on the navigated node, run as the document it is: only when the node is there to be
    // navigated to. The presentation
    // it starts from is the parent walk's own, which holds what only the walk can see (a comment
    // after a sequence item's `-`), not a snapshot taken from the node alone.
    //
    // Not in a document with an alias in it: the navigated node can hold an alias whose anchor
    // lies outside it, or be one, and yq prints those as `*name` (unreadable on its own), which
    // this route cannot reproduce or soundly resolve (ADR-0018 orders refusing first).
    if (need_comments || writes_tag(expr)) && !cursor.index().has_aliases() {
        if let Some((nav, rest, steps)) = split_leading_static_nav(expr) {
            if let GenericResult::OneCursor(navigated) =
                eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
            {
                // A sequence item may carry a comment after its `-`, which the walk of the
                // sequence holds and the item's own cursor does not: snapshot from the document
                // and slice. Any other node is its own snapshot.
                let pristine = if navigated.dash_wrapper_comment().is_some() {
                    let whole =
                        to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor));
                    let Some(whole) = sink.materialize(DiagStyle::Yq, whole, &no_location()) else {
                        return Ok(Vec::new());
                    };
                    // A spelled key (#7999) is the key or the slot the document has there.
                    let steps = static_nav_steps_in(&nav, Some(&whole.0)).unwrap_or(steps);
                    descend_value_and_tree(&whole.0, &whole.1, &steps).map(Some)
                } else {
                    Some(None)
                };
                if let Some(pristine) = pristine {
                    return evaluate_yaml_cursor_core(
                        navigated,
                        &rest,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                        CoreRoute::printed(pristine),
                    );
                }
            }
        }
    }
    let split = if need_comments {
        split_trailing_static_nav(expr)
    } else {
        None
    };
    let Some((prefix, nav, steps)) = split else {
        return evaluate_yaml_cursor_core(
            cursor,
            expr,
            sink,
            need_comments,
            strip_style,
            sort_keys,
            CoreRoute::printed(None),
        );
    };
    let has_aliases = cursor.index().has_aliases();
    // The held comments are placed in each navigated node below, which is what is printed.
    let docs = evaluate_yaml_cursor_core(
        cursor,
        &prefix,
        sink,
        need_comments,
        strip_style,
        sort_keys,
        CoreRoute::inner(None),
    )?;
    let path = meta_path_of(&steps);
    let spelled = jq::walk::any_subexpr(&nav, &mut |e| e.spelled_int_bracket().is_some());
    let mut out = Vec::with_capacity(docs.len());
    for (value, tree) in docs {
        // A spelled key (#7999) is the key or the slot this document has there.
        let resolved = spelled
            .then(|| static_nav_steps_in(&nav, Some(&value)))
            .flatten();
        let resolved_path = resolved.as_deref().map(meta_path_of);
        let steps = resolved.as_deref().unwrap_or(&steps);
        let path = resolved_path.as_deref().unwrap_or(&path);
        // A path the written document has is answered by walking it, without the serialize and
        // re-index pass the evaluator costs; a path it lacks (`null` for an absent key, nothing
        // for a key under a scalar, ...) is the evaluator's to answer, with no tree to attach.
        let navigated: Vec<(OwnedValue, CommentTree)> = match owned_value_at(&value, path) {
            Some(node) => {
                let sub = steps.iter().fold(&tree, |node, step| match step {
                    TreeStep::Key(k) => node.field(k),
                    TreeStep::Index(i) => node.at_index(*i),
                });
                vec![(node.clone(), sub.clone())]
            }
            None => evaluate_input(&value, &nav, sink)?
                .into_iter()
                .map(|nv| (nv, CommentTree::empty()))
                .collect(),
        };
        for (nv, mut sub) in navigated {
            // A standalone comment above or below a mapping value is printed with its *key*, so
            // reading the value on its own (`.a.f`) shows neither, as yq does; a sequence item
            // keeps its own.
            if matches!(steps.last(), Some(TreeStep::Key(_))) {
                *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
            }
            // A navigated-away scalar keeps only its own trailing comment (#852): no style, no
            // anchor, and none of the standalone head/foot comments around it.
            if !matches!(nv, OwnedValue::Object(_) | OwnedValue::Array(_)) {
                sub = CommentTree::leaf(NodeMeta::from_comment_and_style(
                    sub.own().map(str::to_string),
                    "",
                ));
            }
            defer_held_line_comments(&nv, &mut sub, strip_style);
            if has_aliases {
                enforce_anchor_soundness(&nv, &mut sub, sort_keys);
            }
            out.push((nv, sub));
        }
    }
    Ok(out)
}

/// The branches of a query that is itself a `,`, flattened through parentheses and nested commas
/// (`.x, (.y, .z)` is three), or `None` for any other query (#4856).
///
/// A comma is associative, so the outputs are the same in the same order, but each branch is then
/// a query of its own and can answer a node of the document (which carries comments, style and
/// anchors) or a computed value (which carries none) without the one erasing the other.
fn top_level_comma_branches(expr: &Expr) -> Option<Vec<&Expr>> {
    fn unwrap(mut expr: &Expr) -> &Expr {
        while let Expr::Paren(inner) = expr {
            expr = inner;
        }
        expr
    }
    fn flatten<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match unwrap(expr) {
            Expr::Comma(branches) => {
                for branch in branches {
                    flatten(branch, out);
                }
            }
            other => out.push(other),
        }
    }
    let Expr::Comma(branches) = unwrap(expr) else {
        return None;
    };
    let mut out = Vec::with_capacity(branches.len());
    for branch in branches {
        flatten(branch, &mut out);
    }
    Some(out)
}

/// The largest document a `pick` or an `omit` replays the presentation of (#5003, #6906). The
/// replay converts the whole document with its comments, where the plain route reads only what is
/// picked: on a 10 MB document that was 2.7x the time and 3x the memory for the same output. Past
/// this size they print their result without the comments and styles of the nodes they kept, as
/// they did before.
const PICK_REPLAY_MAX_BYTES: usize = 1 << 20;

/// The program and the encoder stage `run_yq` appended to it, if that is how `expr` ends and the encoder
/// writes comments (`-o xml`, `-o lua`, #7156) or prints a node's own text (`-o shell`, `-o ini`, #7204).
fn split_comment_encoder(expr: &Expr) -> Option<(Expr, &YqOutputEncoder)> {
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

/// What the caller of [`evaluate_yaml_cursor_core`] does with its results, grouped so the function
/// stays within clippy's argument limits (as [`FallbackStreamState`] does).
struct CoreRoute {
    /// The document's own snapshot, when the query runs on a node inside it.
    pristine_override: Option<(OwnedValue, CommentTree)>,
    /// The results are printed as YAML documents, whole: a line comment yq's YAML encoder holds is
    /// placed on a later line of the same document (#7230). Not for a result another encoder writes,
    /// or one the caller navigates into before printing it, which places its own.
    places_held_comments: bool,
}

impl CoreRoute {
    /// Results printed as YAML documents.
    fn printed(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: true,
        }
    }

    /// Results the caller encodes otherwise, navigates into, or only inspects.
    fn inner(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
        }
    }
}

/// Evaluate a jq expression directly on a YAML cursor.
///
/// This uses the generic evaluator to preserve position metadata (line/column).
/// Each result carries its parallel [`CommentTree`] (issue #710/#739) —
/// real for `OneCursor`/`ManyCursor` (still-live cursor); for every other
/// result (an already-materialized/computed value with no cursor of its
/// own) it's [`reconcile_presentation`]'s output against the pristine
/// document when `expr` is a shape-preserving write
/// ([`is_alias_sensitive_assign`]) and the caller wants comments at all
/// (`need_comments`). Supported pure reshapes instead get a traced side-tree
/// (#3615); other computed values get [`CommentTree::empty`]. See
/// [`CommentTree`]'s own doc comment for the provenance boundary.
fn evaluate_yaml_cursor_core<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
    route: CoreRoute,
) -> Result<Vec<ResultWithComments>> {
    let CoreRoute {
        pristine_override,
        places_held_comments,
    } = route;
    // #7156: `-o xml` writes the comments of the node it is given, and a write or a built value holds
    // them in its presentation tree and not on a cursor. So the filter runs without its encoder, with
    // comments, and each result is encoded with the tree it came with.
    // A plain read is not taken here: the encoder reads its comments off the cursor, which keeps a
    // detail the tree does not (the line break a blank line leaves under a head comment).
    if let Some((inner, encoder)) = split_comment_encoder(expr).filter(|(inner, _)| {
        pristine_override.is_none()
            && (is_alias_sensitive_assign(inner)
                || reshape_presentation::needed(inner)
                || reshape_presentation::navigation_construction(inner))
    }) {
        let results = evaluate_yaml_cursor_core(
            cursor,
            &inner,
            sink,
            true,
            strip_style,
            sort_keys,
            CoreRoute::inner(pristine_override),
        )?;
        let mut encoded = Vec::with_capacity(results.len());
        for (value, tree) in results {
            match jq::format_yq_encoder_from_tree(encoder, &value, &tree, &cursor) {
                Ok(text) => encoded.push((OwnedValue::String(text.into()), CommentTree::empty())),
                // The results before the one the encoder refuses are printed (#6923).
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    break;
                }
            }
        }
        return Ok(encoded);
    }
    // Snapshot alias-sync context from the pristine document *before*
    // evaluation, only when it could possibly matter (#711): an
    // assignment-family expression against a document that actually has
    // aliases. Everything else (JSON, plain reads, alias-free YAML) pays
    // nothing beyond this one bool check.
    // A decode failure anywhere in this function is an uncaught error like
    // any other (#1247): report it and yield no documents, exactly as the
    // `GenericResult::Error` arm below does.
    let has_aliases = cursor.index().has_aliases();
    // #1982 (code review): cursor-aware, not `generic_to_owned::<YqSemantics, _>(&cursor.value())`
    // -- the same "real cursor in scope but discarded" shape as the two sites
    // this PR fixed, so a tag-forced value's own pristine snapshot doesn't
    // silently resolve to the untagged type. Verified inert in practice today
    // (every alias-sensitive-assign scenario tried matched the oracle either
    // way, since #1351's `alias_identity` live-mirroring already produces a
    // correct value before this snapshot's own comparison runs) -- fixed
    // anyway since it costs nothing and closes the same gap defensively.
    let alias_sync_ctx = match (is_alias_sensitive_assign(expr) && has_aliases)
        .then(|| generic_to_owned_cursor::<YqSemantics, _>(&cursor))
    {
        Some(pristine) => {
            let Some(pristine) = sink.materialize(DiagStyle::Yq, pristine, &no_location()) else {
                return Ok(Vec::new());
            };
            Some((
                pristine,
                collect_alias_groups(cursor),
                succinctly::yaml::collect_merged_members(cursor),
            ))
        }
        None => None,
    };

    // Snapshot the pristine presentation tree *before* evaluation too
    // (#739, ADR-0017): same shape-preserving-write gate as `alias_sync_ctx`
    // above (no aliases required here - a write-family expression against
    // any YAML document can lose style/comments, not just an aliased one),
    // and only when the caller can use the result at all (`need_comments`).
    // `no_comments` below reconciles this against each result document once
    // evaluation finishes.
    //
    // #6880: a subtree of the pristine tree that says nothing (no comment, quoting, flow style,
    // anchor, tag or spelling on any node of it) is one node per node of the subtree for no
    // information: 85 MiB at 20 MiB of `users`, and `reconcile_presentation` builds a second
    // tree of the same size from it. The walk holds the one-word empty tree for each such
    // subtree as it finishes it, which every read answers the same, and
    // `reconcile_presentation` turns into an empty result without a walk. Not when something
    // reads or writes the tree by position or by shape: an alias mark is matched against it, a
    // metadata write (`style =`, `head_comment =`, `tag =`, ...) places something into it, and a
    // plain assignment from a read copies a source subtree's presentation.
    // The gate is read only when the snapshot is taken: a read, or a run with no use for
    // comments, does not walk the expression for it.
    let prune_silent_subtrees = || {
        !has_aliases
            && count_meta_assigns(expr) == 0
            && !writes_tag(expr)
            && !assign_reads_tree_by_shape(expr)
    };
    let presentation_sync_ctx = match ((need_comments || writes_tag(expr))
        && is_alias_sensitive_assign(expr))
    .then(|| match pristine_override {
        Some(sub) => Ok(sub),
        None if prune_silent_subtrees() => {
            to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
        }
        None => to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)),
    }) {
        Some(snapshot) => {
            let Some(snapshot) = sink.materialize(DiagStyle::Yq, snapshot, &no_location()) else {
                return Ok(Vec::new());
            };
            Some(snapshot)
        }
        None => None,
    };

    // Whether a result's tree is reconciled against the document's (a write, #739, or the replay of
    // an entries operator below), and so can hold a comment a write moved off its line (#7230).
    let mut reconciles = presentation_sync_ctx.is_some();

    // Resolve every `PATH <slot> = value` / `PATH <slot> |= filter` (#798)
    // in `expr` before evaluation begins, starting from the pristine
    // document and re-evaluating each earlier pipe stage to reach the
    // document each write actually sees -- comment/style/anchor never
    // depend on which result document is being produced (unlike a real
    // `set_path` write), so there's exactly one answer to compute
    // regardless of how many results `expr` yields, and computing it now
    // lets a validation failure (`unknown style bogus`) suppress the whole
    // result the same way `sink.materialize`'s other early returns in this
    // function already do, matching real yq's own "error, no document
    // printed" contract for this case.
    let resolved_meta_writes = match presentation_sync_ctx.as_ref() {
        Some((pristine, _)) => match resolve_meta_assign_writes(expr, pristine, sink) {
            Some(writes) => writes,
            None => return Ok(Vec::new()),
        },
        // A route that keeps no comments of its own (several results, a constructed value, a
        // bind) cannot place a head, foot or `comments` write, and before #2796 raised for them
        // from the evaluator: say so instead of printing without it. A route with no use for
        // comments at all (`-o json`) has nothing to lose.
        None if need_comments && writes_head_foot_or_comments(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "head_comment/foot_comment/comments = ... is only supported as a top-level \
                     pipe stage of a plain write (#2796)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        // The same refusal for a write behind a navigation (#2679) that
        // `evaluate_yaml_cursor` did not take (a path to one existing node whose write reads no
        // context of its own): `.[] | .b line_comment = "x"` places the comment on a node of a
        // *navigated* subtree, which this route has no tree for, and it was dropped without a
        // word -- the outcome #798's own triage ruled out. Only that shape: a write that a
        // later stage replaces (`.a style = "double" | .a + 1`) has nothing to lose.
        None if need_comments && meta_write_behind_navigation(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "metadata assignment (line_comment/style/anchor = ...) is not supported \
                     behind a navigation that is not a path to one existing node (`.a.b`, \
                     `.[0]`), one that reads the node's own context (`key`, `path`, `line`, a \
                     comment), a document with an alias in it, or a stage that calls a \
                     `def` (#2679)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        // `tag =` has a value effect even under `-o json`, so a route that places no metadata
        // write (a comma, a construction, a bind) refuses it too (#2796).
        None if writes_tag(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "tag = ... is only supported as a top-level pipe stage of a plain write \
                     (#2796)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        None => Vec::new(),
    };

    // Which paths this write actually touches (#870), resolved from the
    // AST alone. Computed only when there is a pristine tree to reconcile
    // against at all, so a plain read pays nothing; `None` (a non-static
    // path) reconciles exactly as it did before #870.
    let write_targets = presentation_sync_ctx
        .as_ref()
        .and_then(|(pristine, _)| collect_write_targets(expr, Some(pristine)))
        .unwrap_or_default();

    // #1351: for the duration of the write, let the evaluator's write entry
    // points see which positions share a node, so a path descending *through*
    // an alias (`.b.p = 9` on `b: *x`) lands on the anchor's node and every
    // alias slot follows -- see `jq::alias_identity`. Same gate as the sync
    // context above: nothing is installed for a read or an alias-free document.
    let mut alias_identity_guard = alias_sync_ctx.as_ref().map(|(_, groups, merged)| {
        alias_identity::enter(
            alias_identity::AliasTable::from_groups(groups.clone()).with_merged(merged.clone()),
        )
    });
    // #4856: a query that is itself a `,` is answered branch by branch (see
    // `top_level_comma_branches`), so a node among computed values keeps its presentation.
    let comma_branches = top_level_comma_branches(expr);
    // A value with no live cursor of its own (an assignment/`del()`
    // result, a computed value, ...) has no comment/style to read directly
    // - but if it came from a shape-preserving write, `presentation_sync_ctx`
    // lets it recover whatever the write didn't touch instead of falling
    // back to genuinely empty (#739).
    // #7231: a chain that writes one node twice is reconciled a stage at a time, the presentation a
    // copy brings included (`staged` then keeps the whole-query copy pass below from running).
    // Not for a document with aliases, whose writes the evaluator redirects through them.
    let chained_stages = presentation_sync_ctx
        .as_ref()
        .filter(|_| !has_aliases)
        .and_then(|_| chained_write_stages(expr, &write_targets));
    let staged = std::cell::Cell::new(false);
    let no_comments = |v: OwnedValue| {
        let comments =
            presentation_sync_ctx
                .as_ref()
                .map_or_else(CommentTree::empty, |(pristine, tree)| {
                    let by_stage = chained_stages.as_deref().and_then(|stages| {
                        reconcile_presentation_by_stage(pristine, tree, &v, stages)
                    });
                    staged.set(staged.get() || by_stage.is_some());
                    by_stage.unwrap_or_else(|| {
                        reconcile_presentation(pristine, tree, &v, &write_targets)
                    })
                });
        let comments = if presentation_sync_ctx.is_some() {
            without_scalar_root_head_after_bom(&cursor, &v, comments)
        } else {
            comments
        };
        (v, comments)
    };
    // `to_owned_with_comments` builds a full parallel `IndexMap`/`Vec` tree
    // alongside the `OwnedValue` one, just to carry comment text - wasted
    // work when the caller can't use it (`-o json`'s output never reads
    // `CommentTree` at all; see `output_value`'s JSON branch) (#710).
    //
    // #1982: the `need_comments == false` arm must still resolve through
    // the *cursor* (`generic_to_owned_cursor`, #747's tag-aware
    // materializer), not `generic_to_owned::<YqSemantics, _>(&c.value())` -- the latter
    // takes a bare value with no cursor attached, so an explicit tag
    // (`!!str 5`, `!!int "5"`, ...) has nowhere to be read from and
    // silently stops applying the moment `-o json` sets `need_comments`
    // to `false`. Confirmed live against yq v4.53.3: `!!str 5` must stay
    // the string `"5"` under `-P -o json` exactly as it does under `-P`'s
    // YAML output, which already went through the cursor-aware path.
    let owned_with_comments = |c: &YamlCursor<'_, W>| {
        if need_comments {
            // The document-root/first-document/scalar-vs-collection gating
            // for a bare result's standalone head/foot now lives in
            // `to_owned_with_comments` itself (#2795 PR B review), since
            // the write path's pristine snapshot (`presentation_sync_ctx`
            // above) needs the exact same rule and was missing it.
            to_owned_with_comments::<_, YqSemantics>(&c.value(), Some(c)).map(|(v, comments)| {
                let comments = without_scalar_root_head_after_bom(c, &v, comments);
                (v, comments)
            })
        } else {
            generic_to_owned_cursor::<YqSemantics, _>(c).map(no_comments)
        }
    };

    // Convert GenericResult to Vec<ResultWithComments>
    //
    // `One`/`Many` (as opposed to `OneCursor`/`ManyCursor`) only ever arise
    // from `eval_generic.rs`'s cursor-loss cascade, which requires an
    // already-cursor-less value to begin with (e.g. via the cursor-less
    // `eval()` entry point `jq`'s DOM path uses) — this function always
    // starts `eval_with_cursor_using` from a real `cursor`, so these two
    // arms are defensive/unreachable here today, kept for exhaustiveness
    // over the shared `GenericResult` enum.
    let convert = |sink: &mut ErrorSink,
                   result: GenericResult<_>|
     -> Result<Vec<ResultWithComments>> {
        match result {
            GenericResult::One(v) => {
                let Some(v) = sink.materialize(
                    DiagStyle::Yq,
                    generic_to_owned::<YqSemantics, _>(&v),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vec![no_comments(v)])
            }
            GenericResult::OneCursor(c) => {
                let Some(v) =
                    sink.materialize(DiagStyle::Yq, owned_with_comments(&c), &no_location())
                else {
                    return Ok(Vec::new());
                };
                Ok(vec![v])
            }
            GenericResult::Many(vs) => {
                let Some(vs) = sink.materialize(
                    DiagStyle::Yq,
                    vs.iter()
                        .map(generic_to_owned::<YqSemantics, _>)
                        .collect::<core::result::Result<Vec<_>, _>>(),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vs.into_iter().map(&no_comments).collect())
            }
            GenericResult::ManyCursor(cs) => {
                let Some(vs) = sink.materialize(
                    DiagStyle::Yq,
                    cs.iter()
                        .map(owned_with_comments)
                        .collect::<core::result::Result<Vec<_>, _>>(),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vs)
            }
            // This is the DOM/slow path (`evaluate_yaml_direct_filtered`'s
            // fallback), reached only when `can_use_m2_streaming` rejects the
            // expression or a flag (`--sort-keys`, color, `--tab`, `--slurp`,
            // `--null-input`, named vars, ...) forces DOM output for every query
            // shape, not just `keys_unsorted`. `syq 'keys_unsorted'` under
            // default flags takes the M2 fast path instead, which streams each
            // key from `fields` without materializing (#685); this arm stays a
            // plain materializing fallback since the DOM path materializes
            // everything else here too. Sort iff `sorted` (#683) -- though in
            // practice `sorted` is always `false` here: `run_yq` always parses
            // in `ParserMode::Yq`, where the `keys` keyword itself resolves to
            // `Builtin::KeysUnsorted` (matching real yq's document-order
            // semantics, see `parser.rs`'s `keys`/`keys_unsorted` handling), so
            // `Builtin::Keys` can never reach this arm through the `yq` CLI.
            // Handled anyway for exhaustiveness and because the generic
            // evaluator is shared with `jq` (#140's `Pipe` dispatch is generic
            // over `V: DocumentValue`).
            GenericResult::LazyKeys {
                fields,
                sorted,
                collapse,
            } => {
                let Some(mut keys) = sink.materialize(
                    DiagStyle::Yq,
                    effective_keys(&fields, collapse),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                if sorted {
                    keys.sort();
                }
                let value = OwnedValue::Array(keys.into_iter().map(OwnedValue::string).collect());
                // #5469: each key is its node, so it keeps that node's anchor, tag, quoting or
                // alias, as the streaming route writes it. A sorted result is in another order.
                let tree = (need_comments && !sorted)
                    .then(|| reshape_presentation::key_nodes(&fields, collapse))
                    .flatten();
                Ok(vec![match tree {
                    Some(tree) => (value, tree),
                    None => no_comments(value),
                }])
            }
            // Same reasoning as `LazyKeys` above, for array `keys`/
            // `keys_unsorted` (#684).
            GenericResult::LazyIndexRange(len) => Ok(vec![no_comments(OwnedValue::Array(
                (0..len).map(|i| OwnedValue::Int(i as i64)).collect(),
            ))]),
            // Same reasoning as `LazyKeys`/`LazyIndexRange` above, for a
            // composed `map` chain (#724, #725) that never resolved into a
            // narrower shape before reaching this materializing DOM boundary.
            //
            // A sequence whose elements are still document nodes keeps what each node
            // carries (its tag, comment, anchor and quoting), as `map(.)` does (#5429). A
            // mapping's key node is one of them: yq prints it quoted as written (#5445).
            GenericResult::LazySeq(seq) => {
                let keeps_nodes = need_comments && presentation_sync_ctx.is_none();
                let built = if keeps_nodes {
                    seq.drain_atomic()
                        .map(reshape_presentation::sequence_of_nodes)
                } else {
                    seq.materialize_atomic::<YqSemantics>()
                        .map(|v| Ok(no_comments(v)))
                };
                match built {
                    Ok(Ok(pair)) => Ok(vec![pair]),
                    Ok(Err(e)) | Err(jq::Control::Error(e)) => {
                        sink.report(DiagStyle::Yq, &e, &no_location());
                        Ok(vec![])
                    }
                    Err(jq::Control::Break(label)) => {
                        sink.report_break(DiagStyle::Yq, &label, &no_location());
                        Ok(vec![])
                    }
                    Err(jq::Control::Halt(code)) => {
                        sink.request_halt(code);
                        Ok(vec![])
                    }
                }
            }
            // jq mode builds this; yq never does, but the DOM boundary answers it
            // as the owned object it stands for (#4044).
            GenericResult::LazyObject(obj) => {
                let object = sink.materialize(
                    DiagStyle::Yq,
                    obj.materialize_atomic::<YqSemantics>(),
                    &no_location(),
                );
                Ok(object.map(no_comments).into_iter().collect()) // patchcov: coverage tolerate-line reason="unreachable: only jq mode builds a LazyObject; this arm is the exhaustiveness answer for the shared enum (#4044)"
            }
            GenericResult::None => Ok(vec![]),
            // Real yq streams nothing before a top-level error/break — a
            // `Partial`'s already-produced prefix is discarded the same way an
            // outright `Error`/`Break` already is (#2392). `Halt` is the one
            // control that keeps its prefix (jq's own `halt` contract, #791/
            // #1897), so it stays its own arm below.
            // An `-o=<format>` encoder runs while yq prints, so the results before the one it
            // refuses are printed (#6923).
            GenericResult::Partial(vs, jq::Control::Error(e)) if e.is_output_encoder() => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                Ok(vs.into_iter().map(no_comments).collect())
            }
            GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                Ok(vec![])
            }
            GenericResult::Owned(v) => Ok(vec![no_comments(v)]),
            GenericResult::ManyOwned(vs) => Ok(vs.into_iter().map(no_comments).collect()),
            GenericResult::Break(label) | GenericResult::Partial(_, jq::Control::Break(label)) => {
                sink.report_break(DiagStyle::Yq, &label, &no_location());
                Ok(vec![])
            }
            // `halt`/`halt_error` (#791): not a diagnostic, so no `sink.report*`
            // call — `request_halt` records the exit code for the caller's loop
            // to short-circuit on, without touching `hit`/`report_count`.
            GenericResult::Halt(code) => {
                sink.request_halt(code);
                Ok(vec![])
            }
            // The outputs already produced no longer vanish behind the failure
            // (#400, #494) — but only for `Halt`; see the merged `Error`/`Break`
            // arms above (#2392).
            GenericResult::Partial(vs, jq::Control::Halt(code)) => {
                sink.request_halt(code);
                Ok(vs.into_iter().map(no_comments).collect())
            }
        }
    };
    let mut docs = match comma_branches {
        None => {
            let result = eval_with_cursor_using::<YqSemantics, _>(expr, cursor);
            drop(alias_identity_guard.take());
            convert(sink, result)
        }
        Some(branches) => {
            // Each branch is evaluated and converted on its own: a node keeps the comments, style
            // and anchors its cursor carries, a computed value has none (#4856). An error anywhere
            // prints nothing, as for the whole query (#2392), and a `halt` keeps what came before.
            let mut all: Vec<ResultWithComments> = Vec::new();
            let mut failed = false;
            for branch in branches {
                let reports = sink.report_count();
                let branch_result = eval_with_cursor_using::<YqSemantics, _>(branch, cursor);
                let converted = convert(sink, branch_result)?;
                if sink.report_count() != reports {
                    failed = true;
                    break;
                }
                all.extend(converted);
                if sink.halted().is_some() {
                    break;
                }
            }
            drop(alias_identity_guard.take());
            Ok(if failed { Vec::new() } else { all })
        }
    };

    // #3615: only containers need source style: bare scalar results strip
    // it below. Trace after evaluation so errors and scalar computations
    // pay no presentation snapshot cost. The source cursor is immutable.
    // The allowlist excludes effects and context-sensitive expressions.
    // The generic evaluator owns semantics, including typed/duplicate keys;
    // a mismatching trace must not supply a guessed tree.
    let mut document_tree: Option<CommentTree> = None;
    if need_comments && reshape_presentation::navigation_construction(expr) {
        // #865: a construction of plain reads is replayed from the nodes it names.
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_))
            {
                if let Some((traced, tree)) =
                    reshape_presentation::trace_navigation_construction(expr, &cursor)
                {
                    if results[0].0 == traced {
                        results[0].1 = tree;
                    }
                }
            }
        }
    } else if need_comments
        && reshape_presentation::needed(expr)
        && (cursor.text().len() <= PICK_REPLAY_MAX_BYTES
            || !reshape_presentation::contains_pick(expr))
    {
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_))
            {
                let input =
                    to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok();
                let reshaped = input
                    .as_ref()
                    .and_then(|input| reshape_presentation::trace(expr, input));
                if let Some((traced, tree)) = reshaped {
                    if results[0].0 == traced {
                        results[0].1 = tree;
                        reconciles = true;
                    }
                }
                // #7081: the document's own tree, for what yq prints before it, is the one just read.
                document_tree = input.map(|(_, tree)| tree);
            }
        }
    }

    // #7081: what yq prints before the document (the comments above it and an explicit `---`, and the
    // root's head comment) comes with the result of an entries operator over the whole document,
    // whether or not the replay above could place the rest of its comments. Not after a byte-order
    // mark, where yq reads the comments above the first node as that node's (#6762, #7084): their
    // place in an entries result is the first entry's (#7089).
    if need_comments
        && !cursor.index().after_bom()
        && reshape_presentation::carries_document_leading(expr)
    {
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_))
            {
                let root = document_tree.take().or_else(|| {
                    to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
                        .ok()
                        .map(|(_, tree)| tree)
                });
                if let Some(root) = root {
                    reshape_presentation::carry_document_leading(&mut results[0].1, &root);
                }
            }
        }
    }

    // #6986: a `map` over a flow-style node prints in flow, whatever its body, as in yq.
    if need_comments {
        if let Ok(results) = &mut docs {
            restyle_flow_map_result(expr, cursor, results);
        }
    }

    if let Some((pristine, groups, merged)) = &alias_sync_ctx {
        if let Ok(docs) = &mut docs {
            for (value, _comments) in docs.iter_mut() {
                sync_merged_members(value, pristine, merged);
                sync_aliased_paths(value, pristine, groups);
            }
        }
    }

    // A value operand that is computed but still names one node (`.b // 0`, `select(true)`) is
    // read as that node by the three passes below (#5249). Only the first assignment of a chain
    // is resolved: a later one reads what an earlier one wrote.
    let resolved_value = presentation_sync_ctx
        .as_ref()
        .and_then(|(pristine_value, _)| resolve_computed_assign_value(expr, pristine_value));
    let pass_expr = resolved_value.as_ref().unwrap_or(expr);
    // Copy the source's trailing comment and flow style through a plain assignment from a static
    // read (#5249). It comes before the alias pass below and carries no anchor mark of its own,
    // so that pass stays the one place an alias mark is decided.
    if let Some((pristine_value, pristine)) =
        presentation_sync_ctx.as_ref().filter(|_| !staged.get())
    {
        for (value, comments) in docs.iter_mut().flatten() {
            propagate_assign_copied_presentation(
                pass_expr,
                value,
                pristine_value,
                pristine,
                comments,
            );
        }
    }

    // Propagate an alias mark through a plain assignment whose value is a
    // static read of an aliased node (#2497): see
    // `propagate_assign_alias_marks`'s own doc comment for the full
    // rationale. Gated on `presentation_sync_ctx` (exactly "there is a
    // reconciled `CommentTree` here worth revisiting") and `has_aliases`
    // (mirroring the gate below on `enforce_anchor_soundness`, the only
    // thing that can act on a mark this pass sets or clears): an
    // alias-free document has no `Aliases` mark anywhere to copy or drop,
    // so there is nothing for this pass to do. Must run after
    // `reconcile_presentation` has produced each result document's tree
    // (via `no_comments`/`owned_with_comments` above) and before
    // `enforce_anchor_soundness` below, which is what actually decides
    // whether the mark this pass adds is safe to keep.
    if has_aliases && presentation_sync_ctx.is_some() {
        if let Ok(docs) = &mut docs {
            let pristine_ctx = presentation_sync_ctx
                .as_ref()
                .map(|(value, tree)| (value, tree));
            for (value, comments) in docs.iter_mut() {
                propagate_assign_alias_marks(pass_expr, value, pristine_ctx, comments);
            }
        }
    }

    // The same for a scalar's source spelling (#2875): not gated on `has_aliases`, since a
    // document with no alias in it still holds `a:` and `a: ~`.
    if presentation_sync_ctx.is_some() {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                propagate_assign_spellings(pass_expr, value, comments);
            }
        }
    }

    // Apply every `PATH <slot> = value` write resolved above (#798) into
    // each result document's own reconciled tree -- same "mutate the
    // already-reconciled tree in place" timing as `propagate_assign_alias_marks`
    // just above, and independent of `has_aliases`: a metadata write matters
    // whether or not the document has any `&anchor`/`*alias` in it at all.
    if !resolved_meta_writes.is_empty() {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                if let Err(refusal) =
                    apply_meta_assign_writes(&resolved_meta_writes, value, comments)
                {
                    // A write the comment tree cannot place exactly (#2796): no document is
                    // printed, as for any other metadata write that fails.
                    sink.report(DiagStyle::Yq, &refusal, &no_location());
                    return Ok(Vec::new());
                }
            }
        } // patchcov: coverage tolerate-line reason="unreachable: every arm of the `match result { .. }` above that assigns `docs` (L3492-3622) constructs `Ok(..)` -- none ever produces `Err`, so this `if let`'s implicit else can't be taken; symmetric to L1625's `?` (#798)"
    }

    // A bare top-level/navigated scalar result drops all its own styling,
    // matching real `yq` (#852) - unlike a scalar nested inside a mapping/
    // sequence, which keeps it (`a: "x"` stays quoted when output as part
    // of the whole document; a standalone `.a` result doesn't). Both
    // `to_owned_with_comments` and `reconcile_presentation` above capture/
    // preserve style uniformly for every node including the root, so this
    // needs its own always-on, top-level-only pass, independent of
    // `need_comments`/`is_alias_sensitive_assign` — real `yq` does this
    // unconditionally, not just for shape-preserving writes.
    //
    // A bare scalar's own `&anchor` goes the same way (#763): real `yq`
    // prints `1`, not `&x 1`, for `.a` on `a: &x 1` — already pinned by
    // `test_yaml_bare_scalar_anchor_dropped_on_query_result_712`. Clearing
    // the whole `NodeMeta` here covers an alias mark too, which
    // `enforce_anchor_soundness` below would drop regardless (see
    // `output_value`'s own note on why a root `*name` is never emittable).
    //
    // The standalone *head* comment is the one exception (#2795 PR B): real
    // `yq` keeps it for the true, unnavigated document root (`. ` on
    // `# h\n42\n` prints `# h`), even though it drops style and anchor there
    // too. `owned_with_comments` above already cleared `comments`' head/foot
    // for every navigated-away scalar, so whatever survives to here is
    // exactly the root case -- `.with_head_foot` carries it through this
    // rebuild unchanged. The *foot* is dropped unconditionally instead,
    // root included (`# h\n42\n# f\n` prints `# h\n42`, live-verified) --
    // real yq's own asymmetry, not a succinctly gap.
    // #7093: not for `--unwrapScalar=false`, where the scalar is a node and keeps them.
    let unwrap_bare_scalars = !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    if let Ok(docs) = &mut docs {
        for (value, comments) in docs.iter_mut() {
            if unwrap_bare_scalars && !matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_))
            {
                let head = comments.meta().head_comment().to_vec();
                let source = comments.meta().clone();
                // The first document's `---` marker survives too (#4086).
                let preamble = comments.meta().preamble().map(str::to_string);
                // The text the scalar was written with (`~`, `True`, `0x1F`, or nothing for
                // an empty value, #3028) is part of the node, not its style: yq prints it
                // back for a bare result too (`.a` on `a:` is an empty line, #2875).
                let spelling = comments.meta().spelling().map(str::to_string);
                *comments = CommentTree::leaf(
                    NodeMeta::from_comment_and_style(comments.own().map(str::to_string), "")
                        .with_spelling(spelling)
                        .with_head_foot_of(head, Vec::new(), &source)
                        .with_preamble(preamble),
                );
            }
        }
    }

    // A line comment yq's encoder cannot write on its node's line waits for a later one (#4377,
    // #7230): the comment of a flow collection `-P` writes in block style, and of a scalar a write
    // replaced with a block collection. Before the style is gone, which says which collections are
    // written in flow.
    if places_held_comments && (strip_style || reconciles) {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                defer_held_line_comments(value, comments, strip_style);
            }
        }
    }

    // `-P`/`--pretty-print` (#705) forces block/plain style regardless of
    // source — a real style-clearing step, not just "there's no style data
    // to clear" like before #739's style tracking existed. Comments and
    // anchor marks stay (`-P` only ever claimed to affect style, and real
    // `yq -P '.'` does keep `&x`/`*x`), so this only touches the style slot
    // of every node, not the tree shape.
    if strip_style {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                *comments = strip_presentation_style(value, comments);
            }
        }
    }

    // Last, once every other pass has settled the values and the marks:
    // strip any `*alias` this document can no longer resolve (#763). Must
    // run after `sync_aliased_paths` above, whose whole job is making an
    // alias's value agree with its anchor's again — running before it would
    // see stale values and drop marks that are about to become valid.
    //
    // `has_aliases` gates it the way it gates `alias_sync_ctx` above, and
    // for a stronger reason than "probably nothing to do": this pass only
    // ever clears `Aliases` marks and never touches a `Declares` one, so a
    // document with no `*name` anywhere has nothing it *could* change. The
    // walk is not free — it visits every node of the reconciled tree — and
    // an alias-free document is the overwhelmingly common case.
    // An `alias = "x"` write (#5483) adds an `Aliases` mark to a document that had none, so it
    // needs the pass too.
    if has_aliases || writes_alias(expr) {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                enforce_anchor_soundness(value, comments, sort_keys);
            }
        }
    }

    docs
}

/// Where yq writes the trailing comment of a collection written in block style, which has no line
/// of its own to end in (#4377, #7230). go-yaml's serializer gives a collection's line comment to
/// its *end* event, and its emitter holds a comment it cannot write yet in two slots
/// ([`HeldComments`]) until a later line takes it. That is the comment of a flow collection `-P`
/// turns into block style (#4377), and the comment of a scalar a write replaced with a block
/// collection, which the node keeps (#7230):
///
/// ```text
/// a: [1, 2] # ec           a:                  - 5 # own                  - a: 1
/// b: [3]    # fc    -P ->     - 1             - 6     .[0] = {"a": 1} ->  - 6 # own
/// c: 4      # gc              - 2
///                           b: # ec
///                             - 3
///                           c: 4 # gc
/// ```
///
/// A block sequence item writes the pending comment on its own line: a scalar or an alias at its
/// end (and one with a comment of its own replaces it), a block collection on its dash, as the
/// head comment of its first member (#4231). A block mapping key moves the pending comment aside,
/// and it waits beside the mapping's entries until a value takes it: a scalar with no comment of
/// its own at its end, a block collection on its key's line. A key with a comment of its own
/// (`k: # note`) replaces both. Whatever is held when the document ends is lost. The walk follows
/// the value's order, which is the order the document is written in.
///
/// `pretty` is `-P`, which writes every non-empty collection in block style. Without it a
/// collection written in flow keeps its comment beside its closing bracket, and the walk does not
/// look inside it: its elements are written on its lines.
///
/// Where yq writes the comment on a dash or key line and a collection written in flow (an empty one
/// included) on the next line, at the sequence's indentation (`- # c` / `[1]`, `b: # c` / `{}`),
/// which it cannot read back, succinctly writes the comment beside the collection
/// (docs/compliance/yq/limitations.md).
fn defer_held_line_comments(value: &OwnedValue, tree: &mut CommentTree, pretty: bool) {
    let mut held = HeldComments::default();
    defer_held_line_comments_at(value, tree, pretty, &mut held, 0);
}

/// The two slots go-yaml's emitter holds a line comment in until a line takes it, for
/// [`defer_held_line_comments`].
#[derive(Default)]
struct HeldComments {
    /// `emitter.LineComment`: the next line that ends writes it, and a node that brings a comment
    /// of its own replaces it.
    pending: Option<String>,
    /// `emitter.key_line_comment`: the pending comment a block mapping key moved aside, for the
    /// next mapping value that can take it. The next key that finds a pending comment replaces it.
    key: Option<String>,
}

/// Whether `value` is a collection with members, the only kind a line comment is held after.
fn is_non_empty_collection(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(members) => !members.is_empty(),
        OwnedValue::Array(items) => !items.is_empty(),
        _ => false,
    }
}

/// Whether `value`, with `tree` for its presentation, is written as a block collection: lines of
/// its own below the line it opens on. An alias is one line, and an empty collection is written
/// `{}` / `[]`.
fn is_written_as_block(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    tree.alias_name().is_none()
        && is_non_empty_collection(value)
        && (pretty || tree.style() != "flow")
}

/// Give a collection whose tree has no member trees (a `Leaf`, which a write that changed the
/// node's kind leaves, or a [`CommentTree::Silent`] one, #6880) the childless tree of its kind, with
/// its own metadata, so a held comment can be placed on a member. A member's tree is added only
/// where one is placed; an absent one reads as the empty tree, as every member of either does.
fn unfold_members(tree: &mut CommentTree, value: &OwnedValue) {
    let unfolded = match (&*tree, value) {
        (CommentTree::Leaf(_) | CommentTree::Silent(SilentKind::Array), OwnedValue::Array(_)) => {
            CommentTree::array(tree.meta().clone(), Vec::new())
        }
        (CommentTree::Leaf(_) | CommentTree::Silent(SilentKind::Object), OwnedValue::Object(_)) => {
            CommentTree::object(tree.meta().clone(), IndexMap::new(), IndexMap::new())
        }
        _ => return,
    };
    *tree = unfolded;
}

/// Whether a mapping value takes the comment its key moved aside when it is no block collection
/// (which takes it on the key's line): a scalar with no comment of its own, and an empty collection
/// written in block style. yq writes the comment on the key's line there and the `{}` / `[]` on
/// the next, which it cannot read back; this build writes it beside the `{}` / `[]`, and drops it
/// when the collection has a comment of its own. An alias, a scalar with a comment of its own and
/// a collection written in flow leave it waiting.
fn takes_key_comment(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    if tree.alias_name().is_some() {
        return false;
    }
    match value {
        OwnedValue::Object(_) | OwnedValue::Array(_) => pretty || tree.style() != "flow",
        _ => tree.own().is_none(),
    }
}

fn defer_held_line_comments_at(
    value: &OwnedValue,
    tree: &mut CommentTree,
    pretty: bool,
    held: &mut HeldComments,
    depth: usize,
) {
    assert_value_tree_depth(depth);
    if !is_written_as_block(value, tree, pretty) {
        // A node that ends its own line: it writes the pending comment there, unless it brings one
        // of its own, which replaces it. Only a sequence item meets a pending comment here, since
        // a mapping key moves it aside first; one written in flow takes it beside its closing
        // bracket (see [`defer_held_line_comments`]).
        if tree.own().is_some() {
            held.pending = None;
        } else if let Some(comment) = held.pending.take() {
            tree.meta_mut().comment = Some(comment);
        }
        return;
    }
    // The comment of a block collection goes with its end event, after its last line. (Read before
    // it is taken: a collapsed collection, which says nothing, stays collapsed.)
    let own = if tree.own().is_some() {
        tree.meta_mut().comment.take()
    } else {
        None
    };
    if held.key.is_some() {
        // A comment a key moved aside can reach a member of a collection that has no tree of its
        // own for them.
        unfold_members(tree, value);
    }
    match (value, &mut *tree) {
        (OwnedValue::Object(members), CommentTree::Object(..)) => {
            for (key, child) in members {
                if held.pending.is_some() || held.key.is_some() {
                    if tree.key_comment(key).is_some() {
                        // The key's own comment ends its line, and replaces both held ones.
                        held.pending = None;
                        held.key = None;
                    } else if let Some(comment) = held.pending.take() {
                        held.key = Some(comment);
                    }
                }
                let CommentTree::Object(_, fields, _) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Object and nothing in the loop changes its variant"
                };
                // A member the tree never saw (one the write added) has nothing to move, but can
                // still take a held comment.
                if held.key.is_some() && !fields.contains_key(key.as_str()) {
                    fields.insert(key.clone(), CommentTree::empty());
                }
                let Some(slot) = fields.get_mut(key.as_str()) else {
                    continue;
                };
                // A block collection is written on the lines below its key, so the held comment
                // ends the key's line, before any of the collection's own lines.
                let on_key = if is_written_as_block(child, slot, pretty) {
                    held.key.take()
                } else {
                    None
                };
                if on_key.is_none() && takes_key_comment(child, slot, pretty) {
                    // A scalar ends its line with the key's held comment, unless it has one of its
                    // own; an empty block collection takes it beside its `{}` / `[]`.
                    if let Some(comment) = held.key.take() {
                        if slot.own().is_none() {
                            slot.meta_mut().comment = Some(comment);
                        }
                    }
                }
                defer_held_line_comments_at(child, slot, pretty, held, depth + 1);
                if let Some(comment) = on_key {
                    tree.set_key_comment(key, comment);
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(..)) => {
            for (i, child) in items.iter().enumerate() {
                let CommentTree::Array(_, slots) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Array and nothing in the loop changes its variant"
                };
                if i >= slots.len() {
                    // An item the tree never saw (one the write added) has nothing to move, but
                    // can still take a held comment.
                    if held.pending.is_none() && held.key.is_none() {
                        continue;
                    }
                    slots.resize_with(i + 1, CommentTree::empty);
                }
                // A collection item opens on its dash, and the writer puts a comment there as the
                // head comment of the item's first member (#4231).
                if is_written_as_block(child, &slots[i], pretty) {
                    if let Some(comment) = held.pending.take() {
                        head_comment_first_member(&mut slots[i], child, comment);
                    }
                }
                defer_held_line_comments_at(child, &mut slots[i], pretty, held, depth + 1);
            }
        }
        _ => {}
    }
    if let Some(comment) = own {
        // One slot: a comment held after a nested collection is replaced by the next one that is
        // held, the parent's (`{x: [1] # xi` / `} # ec` writes `ec`, #4377).
        held.pending = Some(comment);
    }
}
/// Prepend `comment` to the head comment of the first member of the non-empty collection `value`
/// (`tree` is its tree), where the writer renders the comment on a collection item's dash line.
fn head_comment_first_member(tree: &mut CommentTree, value: &OwnedValue, comment: String) {
    // A collection with no tree for its members (a collapsed one, #6880, or the `Leaf` a write that
    // changed the node's kind leaves, #7230) gets an empty one for each, as in the full tree.
    unfold_members(tree, value);
    let first = match (tree, value) {
        (CommentTree::Array(_, items), OwnedValue::Array(_)) => {
            if items.is_empty() {
                items.push(CommentTree::empty());
            }
            items.first_mut()
        }
        (CommentTree::Object(_, fields, _), OwnedValue::Object(members)) => {
            match members.keys().next() {
                Some(key) => {
                    if !fields.contains_key(key.as_str()) {
                        fields.insert(key.clone(), CommentTree::empty());
                    }
                    fields.get_mut(key.as_str())
                }
                None => None, // patchcov: coverage tolerate-line reason="unreachable: only a non-empty collection, written in block style, is given a held comment on its dash"
            }
        }
        _ => None,
    };
    if let Some(first) = first {
        let mut head = vec![comment];
        head.extend(first.meta().head_comment().iter().cloned());
        let meta = first
            .meta()
            .with_head_foot(head, first.meta().foot_comment().to_vec());
        *first.meta_mut() = meta;
    }
}

/// Recursively clear every node's style (issue #705's `-P` gate) while
/// keeping its comments, anchor marks and tree shape untouched — see the
/// `strip_style` call in [`evaluate_yaml_cursor`].
///
/// Anchors deliberately survive `-P`: real `yq -P '.'` on
/// `a: &x 1\nb: *x\n` still prints `a: &x 1\nb: *x` (verified against the
/// pinned binary). `-P` is documented as `... style = ""`, and anchor/alias
/// syntax is identity, not style (#763).
fn strip_presentation_style(value: &OwnedValue, tree: &CommentTree) -> CommentTree {
    strip_presentation_style_at_depth(value, tree, 0)
}

/// Whether yq's encoder keeps a *quoted* string quoted under `-P` (#3614): the YAML 1.1 bool
/// spellings, in any case (`y`, `Yes`, `ON`, `nO`, ...). `-P` strips every other quoted string to
/// plain unless plain would read back as another type; for these it writes the source's own
/// quote style back (`"yes"` stays double, `'on'` stays single), where a plain `off` stays
/// plain. Captured against yq v4.53.3 over 38 spellings in each source style.
fn is_yaml_11_bool_word(text: &str) -> bool {
    ["y", "yes", "n", "no", "on", "off"]
        .iter()
        .any(|word| text.eq_ignore_ascii_case(word))
}

/// `-P` re-resolves a node's type instead of echoing a core tag that only restates it
/// (`!!str 1` is `"1"`, `!!int 5` is `5`, `!!map` is dropped), and keeps every other tag
/// (`!Ref`, `!!binary`, ...), as yq does (#4078). `!!float` goes the same way: a whole
/// float prints its own `!!float` when it needs one.
///
/// A scalar's tag only ever restates its type; a container's does only when it names its own
/// kind (`restates`: `!!seq` on a sequence, `!!map` on a mapping), so `!!str []` and `!!seq {}`
/// keep theirs (#4088). `!!null` is still dropped from a container, as before.
fn strip_core_tag(meta: NodeMeta, restates: Option<&str>) -> NodeMeta {
    let strip = match (meta.tag(), restates) {
        (Some("!!null"), _) => true,
        (Some(tag), Some(kind)) => tag == kind,
        (Some("!!str" | "!!int" | "!!float" | "!!bool" | "!!map" | "!!seq"), None) => true,
        _ => false,
    };
    if strip {
        meta.with_tag(None)
    } else {
        meta
    }
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1017) -- unlike its sibling [`reconcile_presentation`], which #1015
/// already guards, this walker over the same `CommentTree` shape had no
/// guard at all. Currently only fed an already-reconciled/bounded tree,
/// so this is defense-in-depth against that call chain changing, not a
/// currently-live independent crash path.
///
/// Walks `value` alongside `tree` (#3614): a node's quoting is kept when its string is a YAML 1.1
/// bool spelling ([`is_yaml_11_bool_word`]), which the tree alone cannot say. A `value` that does
/// not match the tree's shape contributes `null`, so the node's style is stripped as before.
fn strip_presentation_style_at_depth(
    value: &OwnedValue,
    tree: &CommentTree,
    depth: usize,
) -> CommentTree {
    assert_value_tree_depth(depth);
    // A quoted string keeps its quoting when yq's encoder would (a YAML 1.1 bool spelling), and
    // is otherwise remembered as a string, so a spelling that reads back as a timestamp or a
    // number once plain is quoted rather than echoed bare (#3614).
    // A `-p props` string already carries the marker (#7031), and keeps it: yq's props transcode
    // prints a YAML 1.1 bool spelling plain, so no marked string is one.
    let kept_quote = |text: &str, style: &'static str| match style {
        "single" | "double" if is_yaml_11_bool_word(text) => style,
        s if is_quoted_string_style(s) => VALUE_STYLE_STRING,
        _ => "",
    };
    match tree {
        // Nothing in it has a style to strip or a tag to drop.
        CommentTree::Silent(kind) => CommentTree::Silent(*kind),
        CommentTree::Leaf(meta) => {
            let style = match value {
                OwnedValue::String(text) => kept_quote(text, tree.style()),
                // A kind-changed node is a `Leaf` even when it now holds an empty collection,
                // which keeps its one spelling and the comment beside it (#5258).
                OwnedValue::Object(members) if members.is_empty() && tree.style() == "flow" => {
                    "flow"
                }
                OwnedValue::Array(items) if items.is_empty() && tree.style() == "flow" => "flow",
                _ => "",
            };
            CommentTree::leaf(strip_core_tag(meta.with_style(style), None))
        }
        CommentTree::Array(meta, items) => {
            let elements = match value {
                OwnedValue::Array(elements) => Some(elements),
                _ => None,
            };
            // An empty collection has only one spelling, `[]`, so `-P` leaves its flow style (and
            // with it the comment beside it) alone (#4377).
            let style = if elements.is_some_and(|e| e.is_empty()) && meta.style == "flow" {
                "flow"
            } else {
                ""
            };
            CommentTree::array(
                strip_core_tag(meta.with_style(style), Some("!!seq")),
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let child = elements.and_then(|e| e.get(i)).unwrap_or(&OwnedValue::Null);
                        strip_presentation_style_at_depth(child, v, depth + 1)
                    })
                    .collect(),
            )
        }
        CommentTree::Object(meta, fields, key_comments) => {
            let members = match value {
                OwnedValue::Object(members) => Some(members),
                _ => None,
            };
            let style = if members.is_some_and(|m| m.is_empty()) && meta.style == "flow" {
                "flow"
            } else {
                ""
            };
            CommentTree::object(
                strip_core_tag(meta.with_style(style), Some("!!map")),
                fields
                    .iter()
                    .map(|(k, v)| {
                        let child = members.and_then(|m| m.get(k)).unwrap_or(&OwnedValue::Null);
                        (
                            k.clone(),
                            strip_presentation_style_at_depth(child, v, depth + 1),
                        )
                    })
                    .collect(),
                key_comments
                    .iter()
                    .map(|(k, key_meta)| {
                        // A quoted key spelled as a YAML 1.1 bool keeps its quoting too.
                        // `!!str yes: v` keeps its tag the same way (#4088).
                        let kept = (key_meta.is_quoted() || key_meta.is_str_tagged())
                            && is_yaml_11_bool_word(k);
                        (
                            k.clone(),
                            if kept {
                                key_meta.clone()
                            } else {
                                key_meta.with_style_stripped()
                            },
                        )
                    })
                    .collect(),
            )
        }
    }
}

/// Write the `---` document separator for fast-path YAML output (#175).
///
/// yq separates YAML documents with `---` only between documents that produce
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
/// `terminator` (#1701 code review) says whether the *previous* document's
/// own output already ended in a newline: only `Terminator::Newline` does.
/// `-0` ends a document in `\0` instead, and this
/// function used to assume a trailing `\n` unconditionally -- gluing `---`
/// directly onto the prior document's own last byte with no boundary
/// between them. Confirmed live: join-output (then a `succinctly yq` flag, since
/// removed by #1731) on two YAML documents
/// `a: 1`/`b: 2` produced `a: 1---\nb: 2`, which *reparses* as the single,
/// silently corrupted document `{"a": "1---", "b": 2}` -- `-i` persists
/// that corruption to disk. Inserting an explicit `\n` first whenever the
/// terminator wasn't already one keeps `---` a valid, position-independent
/// YAML document boundary regardless of which terminator style produced the
/// document before it (this needed no divergence-registry entry: `-0`'s own
/// glued-`---` case was verified byte-identical to real yq's own output for
/// the same input, but real yq can't parse that output back either --
/// ADR-0018's carve-out for reference output the tool can't itself read
/// back applies, so fixing it here isn't a fidelity violation).
fn emit_yaml_doc_separator<W: std::io::Write>(
    writer: &mut W,
    streamed: &mut bool,
    will_output: bool,
    no_doc: bool,
    terminator: Terminator,
) -> std::io::Result<()> {
    if *streamed && will_output && !no_doc {
        write_doc_separator_marker(writer, terminator)?;
    }
    *streamed |= will_output;
    Ok(())
}

/// Writes a `\n` iff `terminator` isn't already one -- the shared guard
/// behind every `---`/front-matter-fence write in this file (#1701 code
/// review): each one used to assume the byte immediately before it was
/// already a newline (true for the default terminator, false for
/// `-0`), gluing the marker directly onto the previous
/// document's own last byte and corrupting it on reparse. Called
/// immediately before every such write, never after -- so it composes with
/// whichever exact trailing form (`writeln!(..., "---")`, a bare
/// `write_all(b"---")` followed by the caller's own line-ending logic, etc.)
/// that call site already used.
fn write_doc_marker_newline_guard<W: std::io::Write>(
    writer: &mut W,
    terminator: Terminator,
) -> std::io::Result<()> {
    if !matches!(terminator, Terminator::Newline) {
        writer.write_all(b"\n")?;
    }
    Ok(())
}

/// `write_doc_marker_newline_guard` immediately followed by the `---`
/// separator itself -- the pairing every ordinary (non-front-matter-fence)
/// `---` write in this file needs. Folded into one call after review found
/// the two-line pair repeated verbatim at every such site: each repeat was
/// itself a chance for a future writer to add a 6th and forget the guard,
/// which is exactly how #1701 needed four separate review rounds to find
/// every site that had. The two front-matter fence sites don't use this --
/// they follow the guard with `extend_from_slice`/`write_all` of `---` plus
/// a caller-supplied line ending and body bytes, not a bare `---`+`\n`, so
/// they call `write_doc_marker_newline_guard` directly instead.
fn write_doc_separator_marker<W: std::io::Write>(
    writer: &mut W,
    terminator: Terminator,
) -> std::io::Result<()> {
    write_doc_marker_newline_guard(writer, terminator)?;
    writeln!(writer, "---")
}

/// State for tracking split_doc output separators.
struct SplitDocState {
    has_split_doc: bool,
    /// Same polarity as `DocSeparatorArgs`/`PendingSeparator`'s own
    /// `doc_streamed` (`true` once *any* output has happened), not the
    /// original `is_first_output`'s inverted one -- needed so a `-0` call
    /// site can hand this field straight to `output_value` as its own
    /// deferred separator state (#1709 code review) without an extra
    /// polarity-flipping adapter.
    any_output: bool,
}

impl SplitDocState {
    fn new(has_split_doc: bool) -> Self {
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
    ///
    /// Same `---`-must-start-on-its-own-line fix as `emit_yaml_doc_separator`
    /// (#1701 code review) for the eager case: the previous document's own
    /// terminator might have been `\0`/nothing rather than `\n`, and gluing
    /// `---` directly onto that document's last byte corrupts it on
    /// reparse.
    fn write_separator<W: Write>(
        &mut self,
        writer: &mut W,
        config: &OutputConfig,
    ) -> Result<Option<DocSeparatorArgs<'_>>> {
        if !self.has_split_doc || config.output_format != OutputFormat::Yaml || config.no_doc {
            return Ok(None);
        }
        if config.nul_output {
            return Ok(Some(DocSeparatorArgs {
                doc_streamed: &mut self.any_output,
                no_doc: config.no_doc,
            }));
        }
        if self.any_output {
            write_doc_separator_marker(writer, terminator_from_config(config))?;
        }
        self.any_output = true;
        Ok(None)
    }
}

/// yq-mode's own thin wrapper onto [`output::Terminator::from_flags`] --
/// see that function's own doc for the NUL/newline/join precedence rule
/// and its jq-vs-yq oracle verification. Exists only because
/// jq_runner.rs's own `OutputConfig` names the same flag `raw_output0`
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
fn terminator_from_config(config: &OutputConfig) -> Terminator {
    Terminator::from_flags(config.nul_output, config.join_output)
}

/// Write the appropriate line terminator based on output config.
fn write_terminator<W: Write>(writer: &mut W, config: &OutputConfig) -> Result<()> {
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
/// every `output_value` call site that precedes it with an eager
/// `write_doc_separator_marker` call has the identical bug the M2 path's
/// own `PendingSeparator` was built to close -- a document whose first
/// result fails the NUL check still leaves its separator already on the
/// writer. `None` for a call site with no separator concept of its own
/// (most of `output_value`'s callers -- `-n`, `--raw-input`, `--slurp`,
/// `--split-exp`, ...), matching `DocSeparatorArgs`'s own YAML-only use in
/// `stream_maybe_colored`.
fn write_pending_separator<W: Write>(
    writer: &mut W,
    separator: Option<DocSeparatorArgs<'_>>,
    terminator: Terminator,
) -> Result<()> {
    if let Some(sep) = separator {
        // Reuses the same guard/write/set-flag logic every other terminator
        // mode's separator goes through, rather than hand-duplicating it
        // here (#1709 code review) -- `true` for `will_output` since
        // reaching this point already means this result survived
        // `output_value`'s own NUL check.
        emit_yaml_doc_separator(writer, sep.doc_streamed, true, sep.no_doc, terminator)?;
    }
    Ok(())
}

fn output_value<W: Write>(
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
            write_pending_separator(writer, separator, terminator_from_config(config))?;
            write!(writer, "{s}")?;
            write_terminator(writer, config)?;
            return Ok(());
        }
        // #1129: `-r` writes a scalar's own text, not its JSON encoding, so an
        // integer too big for `i64` prints its digits (`-r -o=json '.a'` is
        // `99999999999999999999`) where the JSON writer would round it. A spelled
        // integer prints its text the same way (`0x1f`, #2802).
        if config.output_format == OutputFormat::Json {
            if let OwnedValue::NumberLiteral(_, literal) = value {
                if succinctly::yaml::overflowed_int_json_text(literal).is_some()
                    || succinctly::yaml::is_spelled_int(literal)
                    || succinctly::yaml::NONFINITE_LITERALS.contains(&&**literal)
                {
                    write_pending_separator(writer, separator, terminator_from_config(config))?;
                    write!(writer, "{literal}")?;
                    write_terminator(writer, config)?;
                    return Ok(());
                }
            }
            // #6867: a computed `NaN` or infinity is Go's own text, as `-r` prints it
            // (`-r -o=json '1 / 0'` is `+Inf`) where the JSON writer has none.
            if let OwnedValue::Float(f) = value {
                if !f.is_finite() {
                    write_pending_separator(writer, separator, terminator_from_config(config))?;
                    write!(writer, "{}", OwnedValue::go_non_finite_float_text(*f))?;
                    write_terminator(writer, config)?;
                    return Ok(());
                }
            }
        }
    }

    // For YAML output format (default)
    if config.output_format == OutputFormat::Yaml {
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
            String::clone(s)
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
                format!("&{anchor} {rendered}")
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
        let head = prepend_head_comment_lines(String::new(), comments.meta().head_comment(), "");
        let head_is_leading = comments.meta().head_is_header();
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
            Some(preamble) => {
                let preamble: String = if config.no_doc_flag {
                    preamble
                        .split_inclusive('\n')
                        .filter(|line| line.trim_end_matches(['\n', '\r', ' ', '\t']) != "---")
                        .collect()
                } else {
                    preamble.to_string()
                };
                preamble
            }
            None => String::new(),
        };
        let leading = if head_is_leading {
            format!("{leading}{head}")
        } else {
            leading
        };
        // After an explicit `---`, the comments and blank lines up to the content are part of the
        // header too. They are kept on the first node (here, at the top of its text) unless the
        // root has a head comment of its own.
        let (leading, body) = if comments.meta().preamble().is_some()
            && comments.meta().head_comment().is_empty()
            && matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
        {
            let (header, rest) = split_leading_comment_lines(&body);
            (format!("{leading}{header}"), rest.to_string())
        } else {
            (leading, body)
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
        let (body, trailing) = if matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            let with_own_comment = if is_flow_safe(value, comments) {
                format!("{body}{}", trailing_comment_suffix(comments, ""))
            } else {
                append_own_comment_line(body, comments.own(), "")
            };
            // A root's own standalone foot comment (#798 PR2, #2795 PR B),
            // same "no parent call site" reasoning as above -- collection
            // roots only, matching the streaming route's own scalar-root
            // exclusion (`# lead\n42\n# foot` keeps `# lead`, drops `# foot`,
            // live-verified against pinned yq; the getter still answers it).
            let trailing =
                append_foot_comment_lines(String::new(), comments.meta().foot_comment(), "").0;
            (with_own_comment, trailing)
        } else if WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
            // #7093: a scalar printed as a node keeps its line comment (`x # c`); its foot comment, as
            // for any scalar root, is still not printed.
            (
                format!("{body}{}", trailing_comment_suffix(comments, "")),
                String::new(),
            )
        } else {
            (body, String::new())
        };
        // A document with no content at all (`# c`, a bare `---`) prints only the header it was
        // written with, and that header's own last line break already ends it: the terminator on
        // top would be a blank line yq never writes (#2875). The twin of the streaming route's
        // `is_header_only_document` skip. Under `-0` the NUL replaces that break instead (#5721).
        let header_only = matches!(value, OwnedValue::Null)
            && comments.meta().spelling() == Some("")
            && (!comments.meta().head_comment().is_empty() || comments.meta().preamble().is_some());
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
        write_pending_separator(writer, separator, terminator_from_config(config))?;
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
        if !header_only || config.nul_output {
            write_terminator(writer, config)?;
        }
        return Ok(());
    }

    // JSON output format. Both compact and pretty route through the shared
    // formatter with yq's control-char escaping so the two agree byte-for-byte
    // on control characters — `\u0008`/`\u000c` (not jq's `\b`/`\f`) and raw
    // DEL/C1 controls — matching `mikefarah/yq` and the M2 streaming fast path
    // (#262). `convention: Preserve` below takes `format_float_yq` (or
    // `json_sourced_float_display`) for floats regardless of compact/pretty:
    // a computed whole float prints `1.0` under both `-o json` and
    // `-o json -I0`, and real yq v4.53.3 agrees on both, which is the
    // behaviour that actually matters. `JsonFormatOpts::json_sourced`'s own
    // doc comment records that yq's compact and pretty JSON agree on float
    // formatting; #2988 removed a dead `float_style` field this site used to
    // pass, which never actually reached this convention's own float
    // rendering.
    let _ = output::take_non_finite_json_write();
    let json_str = output::format_json(
        value,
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
    // A flag the walk cannot explain (a query literal like `1e400` under `--input-format json`,
    // #1498) keeps the `null` it was written with.
    if output::take_non_finite_json_write() {
        if let Some(message) = value.yq_non_finite_json_error(config.sort_keys) {
            anyhow::bail!(message);
        }
    }
    reject_nul_output(&json_str, config)?;
    write_pending_separator(writer, separator, terminator_from_config(config))?;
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

/// Whether `value`/`comments` should render in YAML flow style (`[...]`/
/// `{...}`, issue #739) -- `comments.style() == "flow"`.
///
/// An element's own line comment no longer demotes the collection to block
/// style: a `#` comment runs to the end of the line, so [`render_flow`] breaks
/// the line after it the way go-yaml does (#2708).
fn is_flow_safe(_value: &OwnedValue, comments: &CommentTree) -> bool {
    comments.style() == "flow"
}

/// Whether this node's content is deferred to its own indented block below
/// the `key:`/`-` that introduces it, rather than sharing that line.
///
/// The single definition of a test the block-mapping and block-sequence arms
/// of [`emit_yaml_value_at_depth`] each used to spell inline — extracted
/// because #763 adds a third reason to stay on one line: an aliased node
/// renders as `*name`, so it is inline no matter how large the anchored
/// value it points at happens to be. Getting that wrong renders `b: *x` as
/// a block mapping with `*x` dangling above it.
/// The indent for a block child under a field's value: `indent` rounded up to
/// the next multiple of the output's indent width, as go-yaml's emitter does
/// (#1485, #1881). The DOM twin of `light.rs`'s `compact_child_indent`, and
/// the very same [`deeper_yaml_indent`] so the two writers cannot drift --
/// both are pinned against the same oracle behaviour (#763).
///
/// `config.indent_str` is `-I` copies of the indent character (`\t` alone
/// under `--tab`). Outside a compact block-sequence chain `indent`'s width is
/// already a multiple of it, and this is the ordinary `{indent}{indent_str}`
/// step.
fn compact_child_indent(indent: &str, indent_str: &str) -> String {
    let width = indent_str.chars().count();
    let unit = indent_str.chars().next().unwrap_or(' ');
    deeper_yaml_indent(indent, width, unit)
}

fn defers_to_own_block(value: &OwnedValue, comments: &CommentTree) -> bool {
    comments.alias_name().is_none()
        && !is_flow_safe(value, comments)
        && (matches!(value, OwnedValue::Object(o) if !o.is_empty())
            || matches!(value, OwnedValue::Array(a) if !a.is_empty()))
}

/// `quoted_key` (a key as [`yaml_quote_key`] wrote it) behind mapping key
/// `key`'s own `&name ` anchor declaration and explicit tag, if it has them
/// (#2598, #4088). The key-side twin of [`anchor_decl_prefix`], matching
/// `write_yaml_field_key` in `light.rs`: `&k !Foo key: &v 1`. Allocates only for
/// an anchored, tagged or alias key.
///
/// A key that is an alias is `*name` instead (#5469), with the space yq writes before a block
/// mapping's `:` (`*a : 1`) and none in a flow mapping (`{*a: 1}`).
fn with_key_anchor(comments: &CommentTree, key: &str, quoted_key: String, flow: bool) -> String {
    if let Some(name) = comments.key_alias(key) {
        return if flow {
            format!("*{name}")
        } else {
            format!("*{name} ")
        };
    }
    match (comments.key_anchor(key), comments.key_tag(key)) {
        (Some(name), Some(tag)) => format!("&{name} {tag} {quoted_key}"),
        (Some(name), None) => format!("&{name} {quoted_key}"),
        // #4088: the key's explicit tag, as the streaming writer's
        // `write_yaml_field_key` does.
        (None, Some(tag)) => format!("{tag} {quoted_key}"),
        (None, None) => quoted_key,
    }
}

/// This node's `&name` anchor declaration as ` &name` (leading space), or
/// `""` if it declares none (#763).
///
/// The leading space is part of the returned string because every call site
/// appends it directly after a `:` or `-`, exactly as `write_deferred_value`
/// in `light.rs` does for the streaming writer.
fn anchor_decl_prefix(comments: &CommentTree) -> String {
    comments
        .declared_anchor()
        .map_or_else(String::new, |name| format!(" &{name}"))
}

/// Format a node's own trailing comment (issue #710) as `" # text"`, or
/// `""` if it has none — the single point of change for the separator
/// convention shared by every `emit_yaml_value` call site that appends one
/// *on the same line* as the rest of the value (safe only when that value
/// renders as a single line — a scalar, or an empty/flow-style container).
///
/// A multi-line comment (one `line_comment = "m\nl"` write can store one,
/// #798 — see [`meta_comment_text`] for the stored shape) puts its first
/// line there and every further line on its own line at `indent`, the
/// indent of the line the value sits on (its key's, or its `- `'s). One
/// real-yq quirk on top, live-verified against pinned v4.53.3: at the top
/// level (`indent` empty) go-yaml inserts a blank line before the
/// continuation (`a: 1 # m` / blank / `# l`), and nowhere else (`  b: 1 #
/// m` / `  # l`). An empty stored line stays empty rather than indented.
fn trailing_comment_suffix(comments: &CommentTree, indent: &str) -> String {
    comments
        .own()
        .map_or_else(String::new, |comment| comment_suffix_text(comment, indent))
}

/// [`trailing_comment_suffix`] for a comment string rather than a node's own: the first line
/// after a space, every further line on its own line at `indent`. Also renders a *key's*
/// comment, which can hold two (a comment floated onto it, then its own; #2806).
fn comment_suffix_text(comment: &str, indent: &str) -> String {
    let mut lines = comment.split('\n');
    let mut out = format!(" {}", lines.next().unwrap_or_default());
    for (i, line) in lines.enumerate() {
        if i == 0 && indent.is_empty() {
            out.push('\n');
        }
        out.push('\n');
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
    }
    out
}

/// Append a container's own trailing comment (#710/#793) as a standalone
/// comment line at `indent`, rather than concatenating it onto `body`'s
/// last line the way [`trailing_comment_suffix`] does. `body` here is
/// always genuinely multi-line block content (a non-empty, block-rendered
/// `Array`/`Object`) — gluing the container's *own* comment onto that last
/// line would make it indistinguishable from the last child's own trailing
/// comment on that same line, silently merging two distinct comments into
/// one (#793). `OwnedValue` carries no source flow/block style, so this
/// doesn't attempt to match real `yq`'s exact output (which keeps flow
/// style, staying on one line); it only guarantees the two comments never
/// collide.
fn append_own_comment_line(body: String, own_comment: Option<&str>, indent: &str) -> String {
    match own_comment {
        // Line by line, for the multi-line shape a `line_comment =` write
        // can store (#798): each stored line is already a complete comment
        // line (or empty), so it only needs the indent.
        Some(c) => c.split('\n').fold(body, |mut acc, line| {
            acc.push('\n');
            if !line.is_empty() {
                acc.push_str(indent);
                acc.push_str(line);
            }
            acc
        }),
        None => body,
    }
}

/// Prepend a node's standalone head comment lines (#798 PR2, #2795 PR B) at
/// `indent`, one per source line, before `body` — the DOM twin of
/// `write_head_comments_at`/`write_head_comment_lines` in `light.rs`'s
/// streaming route. `head` is already raw (`#` and all); an empty entry is a
/// blank line *within* the head block and is written bare (no indent),
/// matching [`append_own_comment_line`]'s same per-line convention and the
/// streaming route's own reproduction of an interior blank line.
fn prepend_head_comment_lines(body: String, head: &[String], indent: &str) -> String {
    if head.is_empty() {
        return body;
    }
    let mut out = String::with_capacity(body.len());
    for line in head {
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
        out.push('\n');
    }
    out.push_str(&body);
    out
}

/// Append a node's standalone foot comment lines (#798 PR2, #2795 PR B) at
/// `indent`, one per source line, after `body` — the DOM twin of
/// `write_foot_comments_at`/`write_foot_comment_lines` in `light.rs`'s
/// streaming route. Returns whether anything was appended, so a caller can
/// reproduce that route's rule of a blank line between a foot and a
/// following sibling in the same collection.
fn append_foot_comment_lines(body: String, foot: &[String], indent: &str) -> (String, bool) {
    let out = foot.iter().fold(body, |mut acc, line| {
        acc.push('\n');
        if !line.is_empty() {
            acc.push_str(indent);
            acc.push_str(line);
        }
        acc
    });
    (out, !foot.is_empty())
}

/// Join block-mapping/-sequence entries with `"\n"`, inserting one extra
/// blank line before an entry whose predecessor ended in a foot comment
/// (#2795 PR B) — the DOM twin of `stream_yaml_value`'s `prev_had_foot`
/// handling in `light.rs` for the same rule.
fn join_block_entries(entries: Vec<(String, bool)>) -> String {
    let mut out = String::new();
    for (i, (entry, _)) in entries.iter().enumerate() {
        if i > 0 {
            if entries[i - 1].1 {
                out.push('\n');
            }
            out.push('\n');
        }
        out.push_str(entry);
    }
    out
}

/// An object's entries for the YAML writer: in document order (a repeated key once per entry), each
/// flagged live or shadow, optionally sorted by key.
///
/// An object with no repeated key and no sort is walked in place, one entry at a time, as the writer
/// always did; only the other cases collect. Kept as one small enum so the iterator's state stays
/// out of `emit_yaml_value_at_depth`'s frame, which the nesting-depth guard is sized against (#1017).
enum ObjectEntries<'a> {
    Plain(succinctly::jq::field_map::Iter<'a, OwnedValue>),
    Listed(std::vec::IntoIter<ObjectEntry<'a>>),
}

/// One entry of a mapping: its key, its value, whether it is the live (last) entry of its key,
/// and, for a shadow, its position among that key's earlier entries (0 for the first), which is
/// how [`field_comments_of`] finds the spelling the tree kept for it (#6335).
type ObjectEntry<'a> = (&'a String, &'a OwnedValue, bool, usize);

/// Counts the entries seen per key: the one definition of "the n-th earlier entry of this key"
/// that the writer ([`ObjectEntries`]) and the `to_entries` trace
/// (`reshape_presentation.rs`) share, and that the by-key tree's shadow leaves are numbered by
/// (#6335).
#[derive(Default)]
struct KeyCounts<'a>(std::collections::HashMap<&'a str, usize>);

impl<'a> KeyCounts<'a> {
    /// How many entries of `key` were counted before this one; counts this one.
    fn bump(&mut self, key: &'a str) -> usize {
        let count = self.0.entry(key).or_insert(0);
        let before = *count;
        *count += 1;
        before
    }

    /// How many entries of `key` have been counted.
    fn of(&self, key: &str) -> usize {
        self.0.get(key).copied().unwrap_or(0)
    }
}

impl<'a> ObjectEntries<'a> {
    fn of(obj: &'a ObjectMap, comments: &CommentTree, sort_keys: bool) -> Self {
        if !sort_keys && !obj.has_shadows() {
            return Self::Plain(obj.iter());
        }
        Self::Listed(Self::listed(obj, comments, sort_keys).into_iter())
    }

    #[inline(never)]
    fn listed(obj: &'a ObjectMap, comments: &CommentTree, sort_keys: bool) -> Vec<ObjectEntry<'a>> {
        let mut entries: Vec<_> = obj
            .occurrences()
            .flagged()
            .map(|(k, v, live)| (k, v, live, 0))
            .collect();
        // Only a tree that kept a shadow's spelling has anything to find by ordinal; the rest
        // print the writer's default, so no entry is numbered.
        if comments.has_shadow_leaves() {
            // Document order, so the count of a key's earlier shadows is the ordinal of this one.
            let mut totals = KeyCounts::default();
            for (k, _, live, _) in &entries {
                if !live {
                    totals.bump(k);
                }
            }
            let mut seen = KeyCounts::default();
            for (k, _, live, ordinal) in &mut entries {
                if !*live {
                    let position = seen.bump(k);
                    // A tree that kept a different number of shadows for this key than the
                    // mapping now holds (a write changed the count) cannot be aligned by
                    // position: the entry prints plain rather than another one's spelling.
                    let kept = comments.key_meta(k).map_or(0, |meta| meta.shadows().len());
                    *ordinal = if kept == totals.of(k) {
                        position
                    } else {
                        usize::MAX
                    };
                }
            }
        }
        // Sorting is stable, so a key's entries keep their document order.
        if sort_keys {
            entries.sort_by(|a, b| a.0.cmp(b.0));
        }
        entries
    }
}

impl<'a> Iterator for ObjectEntries<'a> {
    type Item = ObjectEntry<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Plain(iter) => iter.next().map(|(k, v)| (k, v, true, 0)),
            Self::Listed(iter) => iter.next(),
        }
    }
}

/// The tree key-level presentation (quoting, an anchor, a tag, a comment on the key) is read from.
/// It is keyed by key like [`field_comments_of`]'s, so an earlier entry of a repeated key gets none
/// of its sibling's: an anchor declared on the live key is not declared twice.
fn key_comments_of(comments: &CommentTree, live: bool) -> &CommentTree {
    if live {
        comments
    } else {
        CommentTree::shared_empty()
    }
}

/// The presentation subtree for an object entry. The tree is keyed by key, so it describes the
/// live (last) entry of a repeated key; an earlier entry of that key (a shadow, ADR-0027) has none
/// of its own and is written plain rather than wearing its sibling's comments, anchor and style.
/// The one thing a shadow does keep is how its value was spelled (`a:` as an empty value, `~`,
/// `True`), found by its `ordinal` among the key's earlier entries (#6335).
fn field_comments_of<'a>(
    comments: &'a CommentTree,
    key: &str,
    live: bool,
    ordinal: usize,
) -> &'a CommentTree {
    if live {
        comments.field(key)
    } else {
        comments.shadow_field(key, ordinal)
    }
}

/// Emit a YAML value as a string, appending each node's trailing same-line
/// comment from the parallel `comments` tree (issue #710). Flow-style
/// (`in_flow`) contexts never append one — flow items are comma-joined on
/// one line, so there's no meaningful "trailing" position between them.
///
/// `indent` is the exact indent *string* to prepend to this value's own
/// top-level line(s) — not a `depth: usize` repetition count. A block
/// sequence item whose value is a non-empty mapping/sequence renders in
/// real yq's "compact" form (`- ` shares its line with the value's first
/// field/element, and the rest of the value's own content aligns under
/// that first line's content rather than under a full `config.indent_str`
/// step further — see the `Array` arm below), so a plain `depth *
/// config.indent_str` formula can't express every line's indent; passing
/// the literal string lets a compact caller hand down `indent` plus a
/// fixed 2-character offset instead of a whole extra `config.indent_str`
/// step (#785).
fn emit_yaml_value(
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
) -> String {
    emit_yaml_value_at_depth(value, comments, config, indent, in_flow, 0, indent)
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1017) -- see [`reconcile_presentation_at_depth`], the sibling this
/// mirrors: both are the default YAML-target output emitters for a
/// filter's evaluated result (JSON-target has `output::format_json_impl`,
/// guarded by #1015; this is YAML-target's own copy), reachable on a
/// value constructed via `reduce`/`foreach`/etc. with no adversarial
/// document on either side.
///
/// `owner_indent` (#1485, was `recursion_base`): the indent of the *container this value belongs
/// to*, which a flow collection with comments closes at (`render_flow`'s
/// `owner`) -- equal to `indent` everywhere except right after a real-yq
/// "compact" positioning (the `Array` arm's two compact branches below, which
/// pass this call's own pre-compact `indent` rather than the compact-adjusted
/// one they pass as `indent` itself). It no longer steers how deep a block
/// child nests: that is `compact_child_indent`'s round-up from the field's own
/// column (#1881).
fn emit_yaml_value_at_depth(
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
    depth: usize,
    owner_indent: &str,
) -> String {
    assert_value_tree_depth(depth);
    // An alias renders as `*name` and never writes the value it resolves
    // to — the DOM twin of `stream_yaml_value`'s own `YamlValue::Alias`
    // arm in `light.rs` (#763). This has to come before the value dispatch
    // below, not inside it: `to_owned` already cloned the *target's* value
    // into this position, so by here an alias is indistinguishable from a
    // plain copy by shape alone. Emitted structurally rather than as a
    // string, since `yaml_quote_string` quotes anything starting with `*`.
    //
    // `enforce_anchor_soundness` has already cleared any mark that could
    // not be resolved from this document, so reaching here guarantees a
    // matching `&name` is emitted earlier in the output.
    if let Some(name) = comments.alias_name() {
        return format!("*{name}");
    }
    if comments.style() == "tagged"
        || comments.meta().tag().is_some()
        || comments.meta().spelling().is_some()
    {
        if let Some(tagged) = emit_tagged_scalar(value, comments, config, indent, in_flow, depth) {
            return tagged;
        }
    }
    match value {
        OwnedValue::SpelledScalar(kind, _) => emit_yaml_value_at_depth(
            &kind.canonical(),
            comments,
            config,
            indent,
            in_flow,
            depth,
            owner_indent,
        ),
        OwnedValue::Null => "null".to_string(),
        OwnedValue::Bool(b) => b.to_string(),
        OwnedValue::Int(n) => n.to_string(),
        // #1071: a computed non-finite is Go's `NaN`/`+Inf`/`-Inf`, which reads back as a
        // string, so anywhere nested it carries the `!!float` tag a whole float does.
        OwnedValue::Float(f) if f.is_nan() || f.is_infinite() => {
            let text = nonfinite_display_string::<YqSemantics>(*f);
            if depth == 0 {
                text.to_string()
            } else {
                format!("!!float {text}")
            }
        }
        // Real yq drops a computed whole float's decimal point (`2`, not
        // `2.0`) only at document-root scalar position, where it suppresses
        // every tag (issue #949; `echo '!!str 5' | yq '.'` prints a bare
        // `5` too). Anywhere nested -- an object field, an array element,
        // an `-i` in-place edit -- it keeps the same shortest spelling but
        // precedes it with an explicit `!!float` tag whenever that spelling
        // would read back as an int (`a: !!float 2`, issue #1090).
        OwnedValue::Float(f) if depth == 0 => format_float_yq_yaml(*f),
        OwnedValue::Float(f) => format_float_yq_yaml_nested(*f),
        OwnedValue::NumberLiteral(NumberRepr::Float(f), literal)
            if f.is_nan() || f.is_infinite() =>
        {
            nonfinite_literal_display(*f, literal).to_string()
        }
        // #3576: yq's JSON decoder keeps no spelling for a float it reads, so a
        // JSON-sourced run prints the float the way a computed one is (`1e+20`).
        OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if config.json_sourced_floats => {
            output::json_sourced_float_display(*f)
        }
        // #3027: the `0x-10` yq's arithmetic writes for a negative hex or octal result reads back
        // as a string, so anywhere nested it carries the `!!int` tag, as a whole float's `!!float`.
        OwnedValue::NumberLiteral(NumberRepr::Int(_), literal)
            if depth > 0 && int_literal_reads_back_as_string(literal) =>
        {
            tagged_int_literal(literal)
        }
        // #6958: an underscored float echoes its text, which alone reads as an integer or as no
        // number, so anywhere nested it carries the `!!float` tag, as yq's encoder writes it.
        OwnedValue::NumberLiteral(NumberRepr::Float(_), literal)
            if depth > 0
                && succinctly::yaml::is_underscored_float(literal)
                && succinctly::yaml::needs_explicit_float_tag_in_yaml(literal) =>
        {
            format!("!!float {literal}")
        }
        OwnedValue::NumberLiteral(_, literal) => {
            // Echo the source spelling verbatim (#1008) rather than
            // routing through `number_str()`/`format_number_jq_compat`,
            // which reformats per jq's own rules (uppercase `E`, forced
            // sign) -- this file is yq-CLI-only, no jq caller to protect,
            // and yq preserves a document literal's exact text.
            literal.to_string()
        }
        OwnedValue::String(s) => emit_string_scalar(s, comments.style(), in_flow, config, indent),
        OwnedValue::Array(arr) => {
            if arr.is_empty() {
                with_container_tag(value, comments, "[]".to_string())
            } else if in_flow || is_flow_safe(value, comments) {
                // Flow style for nested in flow context
                let ci = flow_continuation(indent, &config.indent_str);
                let child_indent = flow_child_indent(&ci, &config.indent_str);
                let items: Vec<_> = arr
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let elem_comments = comments.at_index(i);
                        let item = emit_yaml_value_at_depth(
                            v,
                            elem_comments,
                            config,
                            &child_indent,
                            true,
                            depth + 1,
                            &ci,
                        );
                        // `[&x 1, *x]` — a flow item's own anchor sits
                        // immediately before it (#763), the DOM twin of
                        // `write_yaml_child_inline` in `light.rs`.
                        let item = match elem_comments.declared_anchor() {
                            Some(anchor) => format!("&{anchor} {item}"),
                            None => item,
                        };
                        flow_item(item, v, elem_comments)
                    })
                    .collect();
                let rendered = render_flow('[', ']', items, &ci, owner_indent);
                with_container_tag(value, comments, rendered)
            } else {
                // Block style sequence
                let items: Vec<(String, bool)> = arr
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let elem_comments = comments.at_index(i);
                        let rendered = if defers_to_own_block(v, elem_comments) {
                            // Both arms below share this same 2-column
                            // "compact" offset — the `- ` prefix's own
                            // width, not a full `config.indent_str` step
                            // (#785/#1362) — so it's computed once here
                            // rather than separately in each arm.
                            let compact_indent = format!("{indent}  ");
                            // An anchor written on the item's own line
                            // (`- &x\n  ...`) takes the slot the compact
                            // form would otherwise put the value's first
                            // field/element in, so the value defers to its
                            // own line below — at the same 2-column compact
                            // width as an unanchored compact element (#1362),
                            // not a full indent step — mirroring
                            // `stream_yaml_value`'s sequence arm in
                            // `light.rs`, which real yq is pinned against
                            // (#763).
                            let tag = block_container_tag(v, elem_comments);
                            if elem_comments.declared_anchor().is_some() || tag.is_some() {
                                let header =
                                    block_header(elem_comments.declared_anchor(), tag.as_deref());
                                // Same "compact" rule as the plain block-sequence
                                // element below: the value's own content aligns
                                // under the `- ` prefix's 2-column width, not a
                                // full `config.indent_str` step (#1362 -- an
                                // anchor on its own line still occupies that `- `
                                // slot, so its value nests exactly as deep as an
                                // unanchored element's would).
                                let val_indent = compact_indent;
                                // `owner_indent` is forwarded unchanged: it only
                                // says where a flow collection with comments
                                // closes. The nesting depth of a block child is
                                // `compact_child_indent`'s rounding (#1881).
                                let val = emit_yaml_value_at_depth(
                                    v,
                                    elem_comments,
                                    config,
                                    &val_indent,
                                    false,
                                    depth + 1,
                                    owner_indent,
                                );
                                let val =
                                    append_own_comment_line(val, elem_comments.own(), &val_indent);
                                format!("{indent}- {header}\n{val}")
                            } else {
                                // A non-empty mapping/sequence element renders
                                // in real yq's "compact" form: `- ` shares its
                                // line with the value's own first field/
                                // element, and the rest of the value's own
                                // content aligns under that first line's
                                // content (`indent` plus the 2-character width
                                // of `- `), not under `indent` plus a full
                                // `config.indent_str` step like an ordinary
                                // nested block (#785).
                                //
                                // `emit_yaml_value` derives every line's own
                                // indent purely from the `indent` string it's
                                // handed, so rendering the element at
                                // `compact_indent` and then stripping that
                                // exact prefix from just the start of the
                                // result (leaving every subsequent line's own
                                // copy of the prefix untouched) reproduces the
                                // "no separate indent for the first line"
                                // effect `stream_yaml_value`'s cursor-based
                                // sibling gets for free from its per-field/
                                // per-element loop only indenting 2nd+ items.
                                // `owner_indent` forwarded unchanged -- see the anchor
                                // branch above.
                                let inner = emit_yaml_value_at_depth(
                                    v,
                                    elem_comments,
                                    config,
                                    &compact_indent,
                                    false,
                                    depth + 1,
                                    owner_indent,
                                );
                                // The element's own comment goes on its own
                                // line rather than glued onto its last
                                // grandchild's line (#793).
                                let inner = append_own_comment_line(
                                    inner,
                                    elem_comments.own(),
                                    &compact_indent,
                                );
                                let first_line = inner
                                    .strip_prefix(compact_indent.as_str())
                                    .unwrap_or(&inner);
                                format!("{indent}- {first_line}")
                            }
                        } else {
                            // A block scalar's content sits two columns in from its
                            // `- `, whatever the indent width (#2707); every other
                            // scalar ignores the indent it is handed.
                            let flow_collection = elem_comments.style() == "flow"
                                && matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_));
                            let val_indent =
                                if flow_collection || matches!(v, OwnedValue::String(_)) {
                                    format!("{indent}  ")
                                } else {
                                    format!("{indent}{}", config.indent_str)
                                };
                            // A flow collection in a sequence item continues two
                            // columns in and closes at the sequence's own indent
                            // (#2708); everything else steps from its own indent.
                            let item = emit_yaml_value_at_depth(
                                v,
                                elem_comments,
                                config,
                                &val_indent,
                                false,
                                depth + 1,
                                if flow_collection { indent } else { &val_indent },
                            );
                            let item = with_foot_trailing_comma(
                                item,
                                flow_collection
                                    && matches!(v, OwnedValue::Object(o) if !o.is_empty())
                                    && !elem_comments.meta().foot_comment().is_empty(),
                            );
                            let comment_suffix = trailing_comment_suffix(elem_comments, indent);
                            let anchor = anchor_decl_prefix(elem_comments);
                            entry_line(indent, "-", &anchor, item, &comment_suffix)
                        };
                        let rendered = prepend_head_comment_lines(
                            rendered,
                            elem_comments.meta().head_comment(),
                            indent,
                        );
                        // #6334: the foot of a last element that is itself a collection is written
                        // when both close: on a line of its own below an empty one, at the indent of
                        // the collection around them.
                        if i + 1 == arr.len()
                            && elem_comments.style() != "flow"
                            && !elem_comments.meta().foot_comment().is_empty()
                            && (matches!(v, OwnedValue::Array(a) if !a.is_empty())
                                || matches!(v, OwnedValue::Object(o) if !o.is_empty()))
                        {
                            let outer =
                                &indent[..indent.len().saturating_sub(config.indent_str.len())];
                            append_foot_comment_lines(
                                rendered + "\n",
                                elem_comments.meta().foot_comment(),
                                outer,
                            )
                        } else {
                            append_foot_comment_lines(
                                rendered,
                                elem_comments.meta().foot_comment(),
                                indent,
                            )
                        }
                    })
                    .collect();
                join_block_entries(items)
            }
        }
        OwnedValue::Object(obj) => {
            if obj.is_empty() {
                with_container_tag(value, comments, "{}".to_string())
            } else if in_flow || is_flow_safe(value, comments) {
                // Flow style for nested in flow context
                let ci = flow_continuation(indent, &config.indent_str);
                let child_indent = flow_child_indent(&ci, &config.indent_str);
                let entries: Vec<_> = ObjectEntries::of(obj, comments, false)
                    .map(|(k, v, live, ordinal)| {
                        let kc = key_comments_of(comments, live);
                        let key = with_key_anchor(
                            kc,
                            k,
                            yaml_quote_key(k, kc.key_style(k), true, config.json_sourced_floats),
                            true,
                        );
                        let field_comments = field_comments_of(comments, k, live, ordinal);
                        let val = emit_yaml_value_at_depth(
                            v,
                            field_comments,
                            config,
                            &child_indent,
                            true,
                            depth + 1,
                            &ci,
                        );
                        // `{x: &y 1, z: *y}` (#763).
                        let anchor = anchor_decl_prefix(field_comments);
                        flow_item(format!("{key}:{anchor} {val}"), v, field_comments)
                    })
                    .collect();
                let rendered = render_flow('{', '}', entries, &ci, owner_indent);
                with_container_tag(value, comments, rendered)
            } else {
                // Block style mapping
                let entries: Vec<_> = ObjectEntries::of(obj, comments, config.sort_keys).collect();

                let items: Vec<(String, bool)> = entries
                    .iter()
                    .map(|(k, v, live, ordinal)| {
                        let kc = key_comments_of(comments, *live);
                        // #1485/#1881: rounded up from the field's own
                        // column -- see `compact_child_indent`.
                        //
                        // #7025 (`-c`): a block sequence under a key sits two columns left of
                        // where the default puts it: at that column less two, whatever column the
                        // key is at (measured against yq at `-I 2`, 3, 4 and 6 over ten nestings
                        // of mappings and sequences).
                        let val_indent = compact_child_indent(indent, &config.indent_str);
                        // `--tab` is succinctly's own flag (yq has none), so there is nothing to
                        // compare a compact tab layout with: it stays as it was.
                        let compact_here = config.compact_seq_indent
                            && !config.indent_str.starts_with('\t')
                            && matches!(v, OwnedValue::Array(a) if !a.is_empty());
                        let val_indent = if compact_here {
                            val_indent[..val_indent.len().saturating_sub(2)].to_string()
                        } else {
                            val_indent
                        };
                        // #3587: a key go-yaml cannot write as a simple key (a line break, over
                        // 128 bytes) is `? key` and the `:` on a line of its own at the
                        // mapping's column. A key with no style, anchor or tag of its own (JSON
                        // or computed, or cleared by `-P`) takes go-yaml's choice of scalar; a
                        // YAML key keeps the spelling it was written in (#4950).
                        // #6230: a quoted key `-P` stripped is a string with no style left, so a
                        // break in it takes go-yaml's choice too (`? |-` and a literal block).
                        let plain_key = (kc.key_style(k).is_empty()
                            || kc.key_style(k) == KEY_STYLE_STRING)
                            && kc.key_anchor(k).is_none()
                            && kc.key_tag(k).is_none();
                        // An alias key is `*name` however long its target is (#5469).
                        let explicit_key = if go_yaml_key_is_simple(k) || kc.key_alias(k).is_some()
                        {
                            None
                        } else if plain_key
                            && (config.json_sourced_floats
                                || k.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']))
                        {
                            // A YAML key too long for a simple key but with no break keeps
                            // the text it was written with: go-yaml's choice would quote a
                            // key that reads as a number, which it did not (#4950).
                            go_yaml_explicit_key_scalar(k, &val_indent, config.indent_str.len())
                        } else if let Some(scalar) = (kc.key_style(k) == "single")
                            .then(|| go_yaml_single_quoted_line_feed(k, &val_indent))
                            .flatten()
                        {
                            // #6075: a source single-quoted key with an empty line keeps its
                            // quotes across the break, the continuation one step in.
                            Some(with_key_anchor(kc, k, scalar, false))
                        } else {
                            Some(with_key_anchor(
                                kc,
                                k,
                                yaml_quote_key(
                                    k,
                                    kc.key_style(k),
                                    false,
                                    config.json_sourced_floats,
                                ),
                                false,
                            ))
                        }
                        .map(|scalar| format!("? {scalar}\n{indent}"));
                        let is_explicit_key = explicit_key.is_some();
                        let key = explicit_key.unwrap_or_else(|| {
                            with_key_anchor(
                                kc,
                                k,
                                yaml_quote_key(
                                    k,
                                    kc.key_style(k),
                                    false,
                                    config.json_sourced_floats,
                                ),
                                false,
                            )
                        });
                        let field_comments = field_comments_of(comments, k, *live, *ordinal);
                        let comment_suffix = trailing_comment_suffix(field_comments, indent);
                        let anchor = anchor_decl_prefix(field_comments);
                        // Check if value needs to be on next line - a
                        // flow-styled container stays on the key's own line
                        // instead, the same as a scalar (#739), and so does
                        // an alias, however large its target (#763).
                        let rendered = if defers_to_own_block(v, field_comments) {
                            // A comment trailing the key's own line, when the
                            // value is deferred to the next line, belongs to
                            // the key, not the value (#765).
                            let key_comment_suffix = comments
                                .key_comment(k)
                                .map_or_else(String::new, |c| comment_suffix_text(c, indent));
                            // For nested containers, emit one `config.indent_str`
                            // step deeper, which handles its own indentation.
                            // The value's own comment goes on its own line
                            // rather than glued onto its last grandchild's
                            // line (#793).
                            let val = emit_yaml_value_at_depth(
                                v,
                                field_comments,
                                config,
                                &val_indent,
                                false,
                                depth + 1,
                                &val_indent,
                            );
                            let val =
                                append_own_comment_line(val, field_comments.own(), &val_indent);
                            // `&x` goes before the key's own comment, not
                            // after it: a `#` runs to end of line, so the
                            // reverse order would bury the anchor inside the
                            // comment text (#763).
                            let tag = block_container_tag(v, field_comments)
                                .map_or_else(String::new, |tag| format!(" {tag}"));
                            if is_explicit_key
                                && anchor.is_empty()
                                && tag.is_empty()
                                && key_comment_suffix.is_empty()
                            {
                                // `? key` / `: a: 1`: the value's first entry shares the
                                // `:` line (#3587), at the column one indent step in. With an
                                // anchor, tag or comment it starts on the next line, as yq's does.
                                let first = val.strip_prefix(val_indent.as_str()).unwrap_or(&val);
                                let pad = " ".repeat(config.indent_str.len().saturating_sub(1));
                                format!("{indent}{key}:{pad}{first}")
                            } else {
                                format!("{indent}{key}:{anchor}{tag}{key_comment_suffix}\n{val}")
                            }
                        } else if let Some(kc) = kc.key_comment_if_value_absent(k) {
                            // The deferred value materialized as nothing at
                            // all - the key's own comment stands alone with
                            // no value token, matching real yq (#765). An
                            // anchor on that absent value still writes
                            // (`? k # c\n: &anc` -> `k: &anc # c`), the DOM
                            // twin of `write_deferred_value`'s own rule
                            // (#1077/#1113).
                            format!("{indent}{key}:{anchor}{}", comment_suffix_text(kc, indent))
                        } else {
                            // A flow collection closes at its mapping's own indent
                            // (#2708); everything else steps from its own.
                            let val = emit_yaml_value_at_depth(
                                v,
                                field_comments,
                                config,
                                &val_indent,
                                false,
                                depth + 1,
                                if field_comments.style() == "flow" {
                                    indent
                                } else {
                                    &val_indent
                                },
                            );
                            // The value's own comment takes priority; fall
                            // back to the key's own comment when the value
                            // has none - covers an explicit key's trailing
                            // comment (`? k # key comment\n: v\n`), which
                            // otherwise has no write site once key and
                            // value collapse onto one output line (#795).
                            // A no-op for the ordinary implicit-key case
                            // (`comment_suffix` is already non-empty then).
                            let comment_suffix = if comment_suffix.is_empty() {
                                // A scalar keeps both of a key's comments, the second on a
                                // line of its own (`b: 5 # floated` / `# own`). A container
                                // here is flow or empty, where yq moves both onto the next
                                // entry (`b: {c: 1}` / `d: 3 # floated` / `# own`): the first
                                // alone stays on the key's line, as before, rather than a
                                // standalone second line that would re-attach to that entry
                                // (#2806).
                                let scalar =
                                    !matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_));
                                kc.key_comment(k).map_or_else(String::new, |c| {
                                    if scalar {
                                        comment_suffix_text(c, indent)
                                    } else {
                                        format!(" {}", c.split('\n').next().unwrap_or_default())
                                    }
                                })
                            } else {
                                comment_suffix
                            };
                            entry_line(indent, &format!("{key}:"), &anchor, val, &comment_suffix)
                        };
                        let rendered = prepend_head_comment_lines(
                            rendered,
                            field_comments.meta().head_comment(),
                            indent,
                        );
                        let (rendered, had_foot) = append_foot_comment_lines(
                            rendered,
                            field_comments.meta().foot_comment(),
                            indent,
                        );
                        // #7025 (`-c` at `-I 2`): the foot comment of the sequence's last item is
                        // written at the key's own column, where yq puts a blank line before the
                        // next entry, as it does after an entry's own foot.
                        let compact_foot = compact_here
                            && val_indent.len() == indent.len()
                            && matches!(v, OwnedValue::Array(a)
                                if field_comments.style() != "flow"
                                    && !field_comments
                                        .at_index(a.len() - 1)
                                        .meta()
                                        .foot_comment()
                                        .is_empty());
                        (rendered, had_foot || compact_foot)
                    })
                    .collect();
                join_block_entries(items)
            }
        }
    }
}

/// Quote a YAML string if needed.
fn yaml_quote_string(s: &str) -> String {
    // Check if string needs quoting
    if s.is_empty() {
        return "''".to_string();
    }

    // Check for special YAML values that need quoting
    let lower = s.to_lowercase();
    let needs_quoting = lower == "null"
        || lower == "true"
        || lower == "false"
        || lower == "~"
        || lower == ".nan"
        || lower == ".inf"
        || lower == "-.inf"
        || s.parse::<f64>().is_ok()
        || s.starts_with('*')
        || s.starts_with('&')
        || s.starts_with('!')
        || s.starts_with('%')
        || s.starts_with('@')
        || s.starts_with('`')
        || s.starts_with('|')
        || s.starts_with('>')
        || s.starts_with('[')
        || s.starts_with('{')
        || s.starts_with('"')
        || s.starts_with('\'')
        || s.starts_with('#')
        || s.starts_with('-') && (s.len() == 1 || s.chars().nth(1) == Some(' '))
        || s.starts_with('?') && (s.len() == 1 || s.chars().nth(1) == Some(' '))
        || s.starts_with(':') && (s.len() == 1 || s.chars().nth(1) == Some(' '))
        || s.contains(": ")
        || s.contains(" #")
        || s.contains('\n')
        || s.contains('\r')
        || s.contains('\t')
        || s.ends_with(':')
        || s.ends_with(' ');

    if needs_quoting {
        yaml_double_quote_escaped(s)
    } else {
        s.to_string()
    }
}

/// Double-quote `s`, escaping as needed — the actual quoting mechanics
/// [`yaml_quote_string`]'s heuristic falls back to whenever it decides
/// quoting is required, factored out so [`yaml_quote_string_with_style`]
/// can also reach it directly to *force* double-quote style regardless of
/// whether the heuristic alone would have required it (#739).
fn yaml_double_quote_escaped(s: &str) -> String {
    // go-yaml's own escape letters (`\0`, `\a`, `\e`, `\x7F`, `\N`, ...), not a
    // `\xNN` for every control character: the form `--eval-all`'s owned-value writer
    // already used, so the two routes agree on a NUL (#4380).
    go_yaml_double_quoted_scalar(s)
}

/// Single-quote `s`, doubling embedded single quotes per YAML's escaping
/// rule. Only meaningful when [`can_single_quote`] agrees this is safe (a
/// single-quoted flow scalar has no escape sequence for control
/// characters).
fn yaml_single_quote_escaped(s: &str) -> String {
    let mut result = String::with_capacity(s.len() + 2);
    result.push('\'');
    for c in s.chars() {
        if c == '\'' {
            result.push_str("''");
        } else {
            result.push(c);
        }
    }
    result.push('\'');
    result
}

/// Whether `s` can round-trip through single-quote style at all — a
/// single-quoted YAML scalar has no escape syntax for control characters
/// (no `\n`, `\t`, ...), unlike double-quoted — and go-yaml's emitter writes nothing it will not
/// write raw there either (a C1 control, U+FEFF, a character outside the BMP; #4858).
fn can_single_quote(s: &str) -> bool {
    !s.chars().any(|c| c.is_ascii_control()) && !succinctly::yaml::has_unwritable_char(s)
}

/// A flow collection's element, with the line comment it carries (#2708): the text is the
/// element as the emitter wrote it.
fn flow_item(text: String, value: &OwnedValue, comments: &CommentTree) -> FlowItem {
    let container = comments.alias_name().is_none()
        && matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_));
    FlowItem {
        text,
        comment: comments.own().map(str::to_string),
        container,
        mapping: comments.alias_name().is_none()
            && matches!(value, OwnedValue::Object(o) if !o.is_empty()),
        // #6334: a mapping entry's are its key's, which the tree keeps on the value's node.
        head: comments.meta().head_comment().to_vec(),
        foot: comments.meta().foot_comment().to_vec(),
    }
}

/// A flow collection nested in the one continuing at `continuation` continues at the
/// next multiple of the indent width above it -- go-yaml's
/// `indent = width * ((indent + width) / width)`, which only differs from adding a
/// step when `continuation` is not itself a multiple (a `- ` offset under `-I3`).
fn flow_child_indent(continuation: &str, step: &str) -> String {
    let width = step.len();
    if width == 0 {
        return continuation.to_string();
    }
    " ".repeat(width * ((continuation.len() + width) / width))
}

/// go-yaml writes a `,` before the `}` of a non-empty flow mapping that owns a foot comment
/// (`- {a: 1,}` with `# c` under it, #5058), which yq reads back as the same mapping. Only for a block
/// sequence's item (a mapping *value*'s trailing comment is its key's foot in yq, which writes no
/// comma, and the output's root has the document's), and for a mapping rendered on one line.
/// `owns_foot` is the item test.
fn with_foot_trailing_comma(mut rendered: String, owns_foot: bool) -> String {
    if owns_foot && rendered.ends_with('}') && !rendered.contains('\n') {
        rendered.insert(rendered.len() - 1, ',');
    }
    rendered
}

/// The tag a non-empty block container carries on its header line: the explicit tag
/// it was written with (`!Foo`, #4078), or the `!!seq`/`!!map` of `style = "tagged"`
/// (#4066). `None` for any other node. An empty or flow container prints its tag
/// inline instead ([`with_container_tag`]).
fn block_container_tag(value: &OwnedValue, comments: &CommentTree) -> Option<String> {
    if !defers_to_own_block(value, comments) {
        return None;
    }
    container_tag(value, comments)
}

/// The tag a container carries: its explicit one, else the derived one under
/// `style = "tagged"`.
fn container_tag(value: &OwnedValue, comments: &CommentTree) -> Option<String> {
    if let Some(tag) = comments.meta().tag() {
        return Some(tag.to_string());
    }
    if comments.style() != "tagged" {
        return None;
    }
    match value {
        OwnedValue::Array(_) => Some("!!seq".to_string()),
        OwnedValue::Object(_) => Some("!!map".to_string()),
        _ => None,
    }
}

/// `rendered` (a flow or empty container) behind its tag (see [`container_tag`]);
/// unchanged for an untagged node. Out of line so the recursive emitter's frame
/// stays small.
#[inline(never)]
fn with_container_tag(value: &OwnedValue, comments: &CommentTree, rendered: String) -> String {
    match container_tag(value, comments) {
        Some(tag) => format!("{tag} {rendered}"),
        None => rendered,
    }
}

/// The header line of a block container that has an anchor, a tag or both:
/// `&x`, `!!map` or `&x !!map`.
#[inline(never)]
fn block_header(anchor: Option<&str>, tag: Option<&str>) -> String {
    match (anchor, tag) {
        (Some(anchor), Some(tag)) => format!("&{anchor} {tag}"),
        (Some(anchor), None) => format!("&{anchor}"),
        (None, Some(tag)) => tag.to_string(),
        (None, None) => String::new(),
    }
}

/// Whether an integer literal's text reads back as something other than an integer, which only
/// yq's own arithmetic writes (`0x-10`, #3027). Out of line, with [`tagged_int_literal`], so the
/// recursive emitter's frame stays small.
#[inline(never)]
fn int_literal_reads_back_as_string(literal: &str) -> bool {
    succinctly::yaml::int_text_reads_back_as_string(literal)
}

/// `literal` behind the `!!int` tag that keeps it an integer.
#[inline(never)]
fn tagged_int_literal(literal: &str) -> String {
    format!("!!int {literal}")
}

/// A scalar behind its tag (#4066, #4078): the explicit tag it was written with
/// (`!Ref`, `!!str`), verbatim, or under `style = "tagged"` the tag of its current
/// value type. `None` for a container (its tag goes on the header line, see
/// [`block_container_tag`]) and for a scalar with neither.
///
/// An explicit tag keeps the value's own style and spelling (`!!str 1`,
/// `!Sub "x-${A}"`, `!Ref Param`); a *derived* one is not quoted for reading back as
/// another type (`!!str 1`, `!!str null`), only for what the syntax needs
/// (`!!str 'x: y'`), a multi-line string is a block scalar (`!!str |-`), and the
/// empty string is the tag alone. A whole computed float already carries its own
/// `!!float` ([`format_float_yq_yaml_nested`]), which must not be doubled.
#[inline(never)]
fn emit_tagged_scalar(
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
    depth: usize,
) -> Option<String> {
    if matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_)) {
        return None;
    }
    if let Some(tag) = comments.meta().tag() {
        let quoted = |q: fn(&str) -> String| plain_scalar_text(value).map(|text| q(&text));
        let text = if let (OwnedValue::String(s), "" | "tagged") = (value, comments.style()) {
            tagged_string_text(s, config, indent, in_flow)?
        } else if let Some(text) = match comments.style() {
            // A non-string behind a tag that was quoted in the source
            // (`!!int "2"`, `!!bool "true"`) stays quoted, as yq keeps it.
            "double" => quoted(yaml_double_quote_escaped),
            "single" => quoted(yaml_single_quote_escaped),
            _ => None,
        } {
            text
        } else {
            // Without the tag (and without a derived one), or it would print twice.
            let style = if comments.style() == "tagged" {
                ""
            } else {
                comments.style()
            };
            let bare = CommentTree::leaf(comments.meta().with_tag(None).with_style(style));
            let text =
                emit_yaml_value_at_depth(value, &bare, config, indent, in_flow, depth, indent);
            // The explicit tag replaces the `!!float` a nested whole float adds itself, and the
            // `!!int` a negative hex or octal result does (#3027).
            match text
                .strip_prefix("!!float ")
                .or_else(|| text.strip_prefix("!!int "))
            {
                Some(spelling) => spelling.to_string(),
                None => text,
            }
        };
        return Some(join_tag(tag, text));
    }
    // How the node was spelled in the source (`~`, `True`, `.5`), when that still names
    // its value (#3028). Empty for an empty value, written as nothing in block context.
    let spelled = comments
        .meta()
        .spelling()
        .filter(|spelling| spelling_names_value(spelling, value))
        .map(|spelling| {
            if spelling.is_empty() && in_flow {
                "null"
            } else {
                spelling
            }
        });
    if comments.style() != "tagged" {
        return spelled.map(str::to_string);
    }
    let (tag, text) = match value {
        OwnedValue::SpelledScalar(kind, _) => {
            return emit_tagged_scalar(&kind.canonical(), comments, config, indent, in_flow, depth);
        }
        OwnedValue::Null => ("!!null", "null".to_string()),
        OwnedValue::Bool(b) => ("!!bool", b.to_string()),
        OwnedValue::Int(n) => ("!!int", n.to_string()),
        OwnedValue::Float(f) if f.is_nan() || f.is_infinite() => (
            "!!float",
            nonfinite_display_string::<YqSemantics>(*f).to_string(),
        ),
        OwnedValue::Float(f) => {
            let spelling = format_float_yq_yaml_nested(*f);
            (
                "!!float",
                spelling
                    .strip_prefix("!!float ")
                    .unwrap_or(&spelling)
                    .to_string(),
            )
        }
        OwnedValue::NumberLiteral(repr, literal) => match repr {
            NumberRepr::Float(f) if f.is_nan() || f.is_infinite() => (
                "!!float",
                nonfinite_literal_display(*f, literal).to_string(),
            ),
            NumberRepr::Float(_) => ("!!float", literal.to_string()),
            NumberRepr::Int(_) => ("!!int", literal.to_string()),
        },
        OwnedValue::String(s) => {
            return Some(join_tag(
                "!!str",
                tagged_string_text(s, config, indent, in_flow)?,
            ));
        }
        OwnedValue::Array(_) | OwnedValue::Object(_) => return None,
    };
    Some(join_tag(tag, spelled.map_or(text, str::to_string)))
}

/// Whether a plain scalar written `spelling` in the source still names `value`: the
/// DOM writer prints the spelling back only for a node whose value it did not change
/// (`True` for `true`, `0x1F` for 31), never for one a write replaced (#3028).
fn spelling_names_value(spelling: &str, value: &OwnedValue) -> bool {
    match (resolve_plain_sourced(spelling, false), value) {
        (ResolvedScalar::Null, OwnedValue::Null) => true,
        (ResolvedScalar::Bool(a), OwnedValue::Bool(b)) => a == *b,
        // A spelled integer is a literal (#2802); a bare `Int` is a computed one, which yq
        // prints canonically wherever it lands (`.a = (.f + 0)` over `a: 0x1f` is `a: 31`).
        (ResolvedScalar::Int(a), OwnedValue::NumberLiteral(NumberRepr::Int(b), _)) => a == *b,
        // Likewise a spelled float (`+2.0`, `.5`, #1356): the bare `Float` at its position is a
        // computed one (`map_values(. + 0)` over `a: +2.0` is `a: !!float 2`).
        (ResolvedScalar::Float(_), OwnedValue::Float(_))
            if succinctly::yaml::is_spelled_float(spelling) =>
        {
            false
        }
        (
            ResolvedScalar::Float(a),
            OwnedValue::Float(b) | OwnedValue::NumberLiteral(NumberRepr::Float(b), _),
        ) => a == *b || (a.is_nan() && b.is_nan()),
        _ => false,
    }
}

/// `tag` then `text`, or the tag alone when there is no text.
fn join_tag(tag: &str, text: String) -> String {
    if text.is_empty() {
        tag.to_string()
    } else {
        format!("{tag} {text}")
    }
}

/// A string as it is written behind a tag that already says it is a string: not
/// quoted for reading back as another type, a block scalar when it has a line break,
/// and `''` rather than nothing for the empty string inside a flow collection, where
/// a tag alone would run into the delimiter.
fn tagged_string_text(
    s: &str,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
) -> Option<String> {
    let text = if s.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']) {
        if in_flow {
            go_yaml_double_quoted_scalar(s)
        } else {
            go_yaml_block_scalar(s, false, indent, config.indent_str.len())
                .unwrap_or_else(|| go_yaml_double_quoted_scalar(s))
        }
    } else {
        go_yaml_tagged_str_scalar(s, in_flow)?
    };
    Some(if text.is_empty() && in_flow {
        "''".to_string()
    } else {
        text
    })
}

/// A string scalar as the DOM writer prints it: a block scalar when its style is
/// `literal`/`folded` (#2707), or when it has no style of its own and holds a line
/// break, which is what go-yaml does with it (`.b = "x\ny"` is `b: |-`). Inside a flow
/// collection, or for a string go-yaml cannot write as a block, a requested block
/// style falls back to double quotes (yq: `["1"]`) and anything else keeps
/// [`yaml_quote_string_with_style`]'s answer.
fn emit_string_scalar(
    s: &str,
    style: &str,
    in_flow: bool,
    config: &OutputConfig,
    indent: &str,
) -> String {
    if !in_flow {
        let folded = match style {
            "literal" => Some(false),
            "folded" => Some(true),
            "" | "flow" | VALUE_STYLE_STRING if s.contains('\n') => Some(false),
            _ => None,
        };
        if let Some(folded) = folded {
            if let Some(block) = go_yaml_block_scalar(s, folded, indent, config.indent_str.len()) {
                return block;
            }
        }
    }
    // #6058: a source single-quoted scalar with a line feed keeps its quotes across the break.
    if style == "single" {
        if let Some(scalar) = go_yaml_single_quoted_line_feed(s, indent) {
            return scalar;
        }
    }
    // U+2028/U+2029 alone: single quotes across lines where go-yaml allows them (#3587), and a
    // source single-quoted scalar is spelled the same way (#4865).
    if matches!(style, "" | "flow" | "single" | VALUE_STYLE_STRING) {
        if let Some(scalar) = go_yaml_unicode_separator_scalar(s, indent, config.indent_str.len()) {
            return scalar;
        }
    }
    if matches!(style, "literal" | "folded")
        || (matches!(style, "" | "flow" | VALUE_STYLE_STRING)
            && s.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
            && go_yaml_forces_double_quotes(s))
    {
        return go_yaml_double_quoted_scalar(s);
    }
    yaml_quote_string_with_style(s, style, in_flow, config.json_sourced_floats)
}

/// One `key:` or `-` entry line: `{indent}{lead}{anchor} {value}{comment}`, with nothing after
/// the lead for an empty value (`push:`, #3028). Out of line so the recursive emitter's frame
/// stays small (see `emit_yaml_value_panics_past_nesting_depth_limit_1017`, which overflows
/// under coverage instrumentation otherwise).
#[inline(never)]
fn entry_line(
    indent: &str,
    lead: &str,
    anchor: &str,
    value: String,
    comment_suffix: &str,
) -> String {
    if value.is_empty() {
        format!("{indent}{lead}{anchor}{comment_suffix}")
    } else {
        format!(
            "{indent}{lead}{anchor} {}",
            with_trailing_comment(value, comment_suffix)
        )
    }
}

/// `rendered` followed by a trailing comment. A block scalar's header is its first
/// line, and that is where its comment goes (`a: | # c`); anywhere else it is the end.
fn with_trailing_comment(rendered: String, comment_suffix: &str) -> String {
    if comment_suffix.is_empty() {
        return rendered;
    }
    // `!!str |-` under `style = "tagged"` (#4066) has its header behind the tag.
    if rendered
        .strip_prefix("!!str ")
        .unwrap_or(&rendered)
        .starts_with(['|', '>'])
    {
        if let Some((header, body)) = rendered.split_once('\n') {
            return format!("{header}{comment_suffix}\n{body}");
        }
    }
    format!("{rendered}{comment_suffix}")
}

/// Quote a YAML string the way [`yaml_quote_string`] does, except honoring
/// a known original style (`"single"`/`"double"`, from [`CommentTree`]'s
/// per-node style — see [`CommentTree::style`]) when there is one and it's
/// safe to reproduce, instead of always falling back to the plain-or-
/// double-quote heuristic. This is what makes an untouched sibling of a
/// write keep its original quote style rather than losing it entirely —
/// `yaml_quote_string`'s heuristic alone only adds quotes where structurally
/// *required*, which is not the same as matching what the source actually
/// wrote (#739's `'single'` repro needs quotes at all, not just safe ones).
///
/// Any other style (`""`, `"flow"`; `"literal"`/`"folded"` are block scalars,
/// written by [`emit_string_scalar`] before this is reached, #2707) falls back
/// to the plain heuristic unchanged; so does [`VALUE_STYLE_STRING`] (`-P`'s "a quoted string, quoting stripped", #3614),
/// as a string known not to be a plain scalar of another type.
fn yaml_quote_string_with_style(s: &str, style: &str, in_flow: bool, json_sourced: bool) -> String {
    // No empty-string special case needed here (unlike `yaml_quote_string`
    // below): every arm already renders `""` correctly on its own -
    // `yaml_double_quote_escaped`/`yaml_single_quote_escaped` produce
    // `""`/`''` for an empty `s`, and the `_` fallback defers to
    // `yaml_quote_string`, which has its own empty-string case. A
    // short-circuit here that always returned `''` regardless of `style`
    // used to flip an untouched double-quoted empty string to single-quote
    // style on a sibling write (found in review).
    match style {
        "single" if can_single_quote(s) => yaml_single_quote_escaped(s),
        "double" => yaml_double_quote_escaped(s),
        // #3588: no style to preserve, so the choice is the encoder's own -- plain, single
        // or double quotes exactly as go-yaml picks them (`go_yaml_dom_scalar`, which also
        // decides what a YAML plain scalar that yq types is) -- rather than
        // `yaml_quote_string`'s approximation, which wrote a date or a number-shaped string
        // bare and chose single or double quotes by a different rule. What it declines (a
        // line break, which go-yaml writes as a block scalar, or a YAML plain scalar yq
        // types as a timestamp or `1_000`) keeps the old text.
        //
        // #3614: a quoted string `-P` stripped ([`VALUE_STYLE_STRING`]) is known to be a string, so
        // it is written as a JSON-sourced one is: plain unless that would read back as another
        // type (a timestamp, `1_000`).
        _ => go_yaml_dom_scalar(
            s,
            in_flow,
            json_sourced || style == VALUE_STYLE_STRING,
            false,
        )
        .unwrap_or_else(|| yaml_quote_string(s)),
    }
}

/// Quote a YAML key if needed.
///
/// #3588: a key is a string with no style of its own here, so it takes the encoder's
/// choice (`flow` is whether it sits in a `{...}` mapping), except for what
/// `go_yaml_dom_scalar` leaves to the heuristic below: a key with a line break, which
/// go-yaml writes in `? ` explicit-key syntax (#3587) and this writer does not, and the
/// empty key of a YAML document. A key reaches this writer as its display text, with no
/// record of whether it was a string, so in a YAML document one spelled like a number, a
/// bool, a null or a timestamp (`200: ok`, `~: v`) is echoed as it is rather than quoted
/// into a string key; `json_sourced` lifts that, since a JSON key is always a string.
///
/// #3601: a key the source quoted carries that `style` and is written as it was, and is
/// known to be a string - see [`CommentTree::key_style`].
fn yaml_quote_key(s: &str, style: &str, flow: bool, json_sourced: bool) -> String {
    // #3601: a key that was quoted in the source keeps its quoting, as a value does
    // (`yaml_quote_string_with_style`) - and it is known to be a string, which the
    // typed-key guard below cannot tell, so `"1": 3` stays a string key.
    match style {
        "single" if can_single_quote(s) => return yaml_single_quote_escaped(s),
        "double" => return yaml_double_quote_escaped(s),
        // `-P` stripped the quoting but not the fact that the key is a string, so it
        // is written the way go-yaml writes any string: plain unless that would read
        // back as another type.
        KEY_STYLE_STRING => {
            if let Some(scalar) = go_yaml_dom_scalar(s, flow, true, true) {
                return scalar;
            }
        }
        _ => {}
    }
    if let Some(scalar) = go_yaml_dom_scalar(s, flow, json_sourced, true) {
        return scalar;
    }
    // Keys have similar rules but are a bit more permissive
    if s.is_empty() {
        return "''".to_string();
    }

    let needs_quoting = s.contains(':')
        || s.contains('#')
        || s.contains('\n')
        || s.contains('\r')
        || s.starts_with('-')
        || s.starts_with('?')
        || s.starts_with('[')
        || s.starts_with('{')
        || s.starts_with('"')
        || s.starts_with('\'')
        || s.starts_with('*')
        || s.starts_with('&')
        || s.starts_with('!')
        || s.ends_with(' ');

    if needs_quoting {
        let mut result = String::with_capacity(s.len() + 2);
        result.push('"');
        for c in s.chars() {
            match c {
                '"' => result.push_str("\\\""),
                '\\' => result.push_str("\\\\"),
                '\n' => result.push_str("\\n"),
                '\r' => result.push_str("\\r"),
                '\t' => result.push_str("\\t"),
                _ => result.push(c),
            }
        }
        result.push('"');
        result
    } else {
        s.to_string()
    }
}

/// `text` split after its leading comment and blank lines: the part yq reads as a header.
fn split_leading_comment_lines(text: &str) -> (&str, &str) {
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() || line.starts_with('#') {
            end += line.len();
        } else {
            break;
        }
    }
    text.split_at(end)
}

/// A document as yq's `-C` prints it (#5416): the comments and `---` lines kept from before it, in
/// grey and apart from it; then the document, colored by its tokens, with `trailing` comments
/// added to its text; or, for a scalar result, `body` as it is.
fn colorize_yaml_document(leading: &str, body: &str, trailing: &str, bare_scalar: bool) -> String {
    let mut result = String::with_capacity((leading.len() + body.len() + trailing.len()) * 2);
    go_yaml_color::color_leading_content(leading, &mut result);
    if bare_scalar {
        result.push_str(body);
        return result;
    }
    let mut colorizer = YamlColorizer::default();
    colorizer.push_str(body, &mut result);
    if !trailing.is_empty() {
        let mut fed = String::new();
        go_yaml_color::color_trailing_content(trailing, &mut fed);
        colorizer.push_str(&fed, &mut result);
    }
    colorizer.finish(&mut result);
    result
}

/// Colorize YAML text as yq's `-C` does (#5416).
#[cfg(test)]
fn colorize_yaml(yaml: &str) -> String {
    let mut result = String::with_capacity(yaml.len() * 2);
    let mut colorizer = YamlColorizer::default();
    colorizer.push_str(yaml, &mut result);
    colorizer.finish(&mut result);
    result
}

/// Parse a `--argjson` value into an `OwnedValue`.
///
/// #2052: validated by [`validate::validate_jq_lenient`] -- this crate's own
/// RFC 8259 validator in jq's accept-set -- then materialized through the
/// *same* `JsonIndex` + `to_owned_canonicalizing_numbers_at_depth` pair
/// `parse_input`'s own `--input-format json` arm uses. Before that it was
/// `serde_json::from_str` with a retry against `jq_runner`'s text-rewriting
/// normalizer chain; see `jq_runner::parse_json_value` for why the chain
/// went away.
///
/// Materializing the way yq's own JSON input already does, rather than
/// through `serde_json::Value`, is what keeps this function's #978
/// convention intact now that the normalized copy it used to reparse no
/// longer exists: `--argjson` still discards a number literal's source
/// spelling (`1.500` -> `1.5`, `1.0` -> `1`) exactly as `-p json` does, and
/// still does *not* preserve it the way `succinctly jq`'s own `--argjson`
/// does (#1058 fixed fidelity for jq mode deliberately, not for yq -- real
/// mikefarah/yq has no `--argjson` flag at all, so there is no oracle to
/// match on fidelity, and yq's `--input-format json` path discards it on
/// purpose). It also brings the stray-comma rejection that materializer
/// already carries (`[1,]`, `[,]`, #2262/#2781) to this flag for free,
/// where `serde_json` was previously the only thing refusing them.
///
/// A magnitude-overflowing literal (`--argjson x 1e400`) stays rejected,
/// which `serde_json`'s own "number out of range" used to provide for free
/// and [`has_non_finite_number`] now provides deliberately. **This is the
/// half of #2052 where the two modes part company** (ADR-0018 rule 2 -- the
/// mode decides): jq 1.7.1 accepts `1e400` as `1E+400`, so jq mode now does
/// too, but real yq's own JSON input path refuses it
/// (`printf '{"a":1e400}' | yq -p json '.a'` is
/// `strconv.ParseFloat: parsing "1e400": value out of range`, v4.53.3), and
/// this materializer has nowhere to put an infinity: YAML output would
/// render `.inf` -- which real yq then cannot read back
/// (`yq -o=json` on `.inf` is `strconv.ParseFloat: parsing ".inf": invalid
/// syntax`) -- and `-o=json` printed a silent `null` until #6867, exactly the
/// outcome #1095 added the serde gate to prevent.
fn parse_json_value(s: &str) -> Result<OwnedValue> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(OwnedValue::Null);
    }
    // A bare trailing dot (`5.`) is read, as the `-p json` reader reads it (#6063).
    validate::Validator::new(s.as_bytes())
        .jq_lenient()
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    let index = JsonIndex::build(s.as_bytes());
    let cursor = index.root(s.as_bytes());
    let value = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    if has_non_finite_number(&value) {
        return Err(anyhow::anyhow!("invalid JSON: {s}: number out of range"));
    }
    Ok(value)
}

/// Whether `value` holds a number too large for `f64` to represent, at any
/// depth (#2052).
///
/// The acceptance half of `parse_json_value`'s overflow rule above: an
/// `f64` that came from a literal is non-finite only if that literal
/// overflowed. jq's own non-finite spellings (`nan`, `NaN5`, `Infinity`,
/// `-inf`), which the shared lenient validator admits since #2877, never
/// get this far -- `to_owned_canonicalizing_numbers_at_depth` refuses them
/// at the arm they reach, so this stays the overflow check it was. A
/// leading `+` (`+1`) is finite and *is* admitted, consistent with the
/// `007`/`.5` this flag already takes under #2052's `-p json` mirroring
/// convention; real yq has no `--argjson` at all, so there is no oracle
/// either way. Checked over the materialized value rather than the source
/// text because the overflow is a property of the conversion, not of the
/// spelling -- `1e400`, `-1e400` and `1e400000000000` are all different
/// texts and one outcome.
fn has_non_finite_number(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Float(f) => !f.is_finite(),
        OwnedValue::Array(items) => items.iter().any(has_non_finite_number),
        OwnedValue::Object(map) => map.values().any(has_non_finite_number),
        _ => false,
    }
}

/// Parse variables from command line arguments.
fn parse_variables(args: &YqCommand) -> Result<EvalContext> {
    let mut context = EvalContext::default();

    // Process --arg (string values)
    for chunk in args.arg.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = OwnedValue::String(chunk[1].clone().into());
            context.named.insert(name, value);
        }
    }

    // Process --argjson (JSON values)
    for chunk in args.argjson.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = parse_json_value(&chunk[1])
                .with_context(|| format!("invalid JSON for --argjson {name}"))?;
            context.named.insert(name, value);
        }
    }

    Ok(context)
}

/// Build the `$ARGS` special variable (`{named, positional}`), mirroring
/// `jq_runner::build_args_var`.
///
/// yq has no positional-argument flags (`--args`/`--jsonargs`), so `positional`
/// is always an empty array; `named` carries the `--arg`/`--argjson` values.
fn build_args_var(context: &EvalContext) -> OwnedValue {
    let mut args_obj = IndexMap::new();
    args_obj.insert(
        "named".to_string(),
        OwnedValue::Object(context.named.clone().into()),
    );
    args_obj.insert("positional".to_string(), OwnedValue::array());
    OwnedValue::Object(args_obj.into())
}

/// Whether `expr` mentions the `split_doc` builtin anywhere.
///
/// Decides whether output uses per-result document separators.
///
/// Was 199 lines of hand-written traversal, exhaustive over `Expr` but ending
/// its inner `Builtin` match in `_ => false` -- so twelve sub-expression-
/// carrying builtins were treated as leaves and `split_doc` hidden inside one
/// of them went unreported. `jq::walk::builtin_kids` has no wildcard arm, so
/// that class of miss is now a compile error rather than a silent wrong
/// answer (#1309).
fn contains_split_doc(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SplitDoc))
}

/// yq's `eval` (`e`) and `eval-all` (`ea`) subcommands (#7040).
///
/// cobra takes the first positional argument as the subcommand when it names one, wherever the
/// flags stand around it (`yq -n e 1`, `yq e -n 2`), and only the first (`yq .a e d.yaml` reads
/// `e` as a file). `eval` is the root command's own behaviour, so the word is dropped; `eval-all`
/// also evaluates once over every document, as `--eval-all` does. The word is case-sensitive.
fn resolve_subcommand(args: &mut YqCommand) {
    let all_at_once = match args.filter.as_deref() {
        Some("e" | "eval") => false,
        Some("ea" | "eval-all") => true,
        _ => return,
    };
    args.eval_all |= all_at_once;
    // The next positional is the expression, or the first file when there is none to take.
    args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
}

/// Whether yq reads `path` as a file when it decides what its first positional argument is: it
/// exists (a symlink is followed) and is not a directory (`maybeFile`, `cmd/utils.go`).
fn names_a_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
}

/// yq's `processArgs` (#7027): which positional arguments are the expression and which are files.
///
/// With neither `--expression` nor `--from-file`, the first positional is looked up on the file
/// system, because yq lets the expression be left out:
///
/// - a name that ends in `.yq` and is a file holds the expression (`yq x.yq d.yaml`);
/// - `-` and any other file are inputs, and the expression is `.` (`yq d.yaml`);
/// - anything else, including a directory, is the expression.
///
/// An empty `--expression` is no `--expression`, as in yq.
fn resolve_positionals(args: &mut YqCommand) {
    if args.expression.as_deref() == Some("") {
        args.expression = None;
    }
    if args.from_file.is_some() || args.expression.is_some() {
        return;
    }
    let Some(first) = args.filter.clone() else {
        return;
    };
    if first.ends_with(".yq") && names_a_file(&first) {
        // The rest are inputs: `from_file` makes the next positional the first of them.
        args.from_file = Some(std::path::PathBuf::from(first));
        args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
    } else if first == "-" || names_a_file(&first) {
        // An empty expression is `.`, and every positional is a file.
        args.expression = Some(String::new());
    }
}

/// Get input files from arguments.
fn get_input_files(args: &YqCommand) -> Vec<String> {
    // When --from-file is used, the 'filter' field becomes the first input file
    // because the filter comes from a file instead of command line
    let mut files = Vec::new();

    if args.from_file.is_some() || args.expression.is_some() {
        // When --from-file or --expression (#7025) is used, the first positional arg (if any) is an
        // input file
        if let Some(ref first_file) = args.filter {
            files.push(first_file.clone());
        }
    }

    // Add remaining files
    files.extend(args.files.iter().cloned());

    files
}

/// Collapse a top-level `Partial(prefix, Error|Break)` into a bare
/// `Error`/`Break`, discarding `prefix`. Real yq streams nothing before a
/// top-level error/break (#2392) — `evaluate_yaml_cursor` and
/// `query_result_to_owned_values` apply the identical rule by merging into
/// their existing `Error`/`Break` match arms directly, but the M2 streaming
/// path (`stream_cursor!` below) has no match statement to merge into, so
/// this collapses the result before it reaches `produces_output()`/
/// `stream_yaml`/`stream_json`. `Halt` keeps its prefix (jq's own `halt`
/// contract, #791/#1897) and passes through unchanged.
fn discard_yq_partial_prefix<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    match result {
        GenericResult::Partial(_, jq::Control::Error(e)) => GenericResult::Error(e),
        GenericResult::Partial(_, jq::Control::Break(label)) => GenericResult::Break(label),
        other => other,
    }
}

/// What a streamed query's branches answered, in order (#5283): the one result of a query that is
/// not a comma (no allocation, this is the per-document hot path), or those of a top-level comma.
enum BranchResults<V: DocumentValue> {
    One(Option<GenericResult<V>>),
    Many(std::vec::IntoIter<GenericResult<V>>),
}

impl<V: DocumentValue> Iterator for BranchResults<V> {
    type Item = GenericResult<V>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::One(result) => result.take(),
            Self::Many(results) => results.next(),
        }
    }
}

/// An array of document nodes (#3475) that fails to decode is the failure, and prints nothing.
///
/// The streamers write each node as they read it, so a scalar that fails to decode (`"x\q"`), a
/// complex key that collides with another after its display form, or a node past the depth limit
/// would be found with the array already half written. The owned route this replaces found all
/// three before it wrote a byte; [`validate_cursor`] is that walk, instantiated to build nothing.
/// Every element of an [`is_array_of_nodes`] array is a cursor of a `from_cursors` source, so
/// gathering them copies pointers (the `select` ran while the array was built). Were that to fail,
/// the streamer gathers the same elements the same way before it writes a byte, so the failure is
/// its to report and there is nothing here to validate.
fn validated_array_of_nodes<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    if let GenericResult::LazySeq(seq) = &result {
        if let Ok(items) = seq.as_ref().clone().drain_atomic() {
            for item in &items {
                if let LazyElem::Cursor(node) = item {
                    if let Err(error) = validate_cursor::<YqSemantics, _>(node) {
                        return GenericResult::Error(error);
                    }
                }
            }
        }
    }
    result
}

/// Evaluate each of `branches` against `cursor` and collapse a partial failure the way a lone
/// query does (#2392).
///
/// A comma that fails in any branch prints nothing for the others (#2392, #4856), so the first
/// failed branch is the only result streamed and its diagnostic is the whole output. That covers a
/// failure the evaluation raised; one found while a later branch streams (an undecodable scalar)
/// comes after the earlier branches were written, as it does for `.[]`.
fn stream_branch_results<C: DocumentCursor + Copy>(
    branches: &[&Expr],
    cursor: C,
    validate_nodes: bool,
) -> BranchResults<C::Value> {
    let eval = |branch: &Expr| {
        let result =
            discard_yq_partial_prefix(eval_with_cursor_using::<YqSemantics, _>(branch, cursor));
        // #3475: an array of nodes reads its elements for the first time while they stream, and an
        // array is atomic, so each is checked before the first byte is written.
        if validate_nodes {
            validated_array_of_nodes(result)
        } else {
            result
        }
    };
    if let [only] = branches {
        return BranchResults::One(Some(eval(only)));
    }
    let mut results: Vec<_> = branches.iter().map(|branch| eval(branch)).collect();
    if let Some(at) = results.iter().position(GenericResult::is_failure) {
        results = vec![results.swap_remove(at)];
    }
    BranchResults::Many(results.into_iter())
}

/// Main entry point for the yq command.
///
/// Runs [`run_yq_inner`] behind the net for the depth guards yq's own write
/// pipeline asserts (#3278): `owned_value_align_hash`,
/// `reconcile_presentation_at_depth`, `scan_anchor_soundness`,
/// `strip_presentation_style_at_depth` and `emit_yaml_value_at_depth` each
/// `assert_value_tree_depth` on the *result* of an evaluation that already
/// succeeded (`.a |= deep(400)` builds a value past `MAX_VALUE_TREE_DEPTH`
/// with no adversarial document involved), so there is no `Result` to thread
/// the signal through without re-signing the whole emission recursion. This
/// boundary reports exactly that panic -- and only that one -- as the
/// diagnostic `run_jq` already gives it, exiting with yq's own error status;
/// any other panic is re-raised unchanged.
pub fn run_yq(args: YqCommand) -> Result<i32> {
    // yq dies of SIGPIPE on a closed standard output or error whatever it inherited, a blocked
    // mask included (#7732, #7857).
    super::sigpipe::restore_default_on_this_thread();
    super::jq_runner::silence_depth_guard_panic_line();
    JSON_STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = None);
    // `-e` exits 1 for "no match" too, which says nothing about the stream's bad value.
    let exit_status = args.exit_status;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        jq::with_value_depth_on_stack_floor(|| run_yq_inner(args))
    }));
    match outcome {
        // #2839: the good values of a `-p json` stream are out; now the bad one.
        Ok(Ok(code))
            if code == exit_codes::SUCCESS || (exit_status && code == exit_codes::YQ_FAILURE) =>
        {
            if let Some(message) = JSON_STREAM_TAIL_ERROR.with(|e| e.borrow_mut().take()) {
                eprintln!("Error: YAML parse error: {message}");
                return Ok(exit_codes::YQ_FAILURE);
            }
            Ok(code)
        }
        Ok(result) => result,
        Err(payload) => {
            let Some(message) = depth_guard_panic_message(&*payload) else {
                std::panic::resume_unwind(payload);
            };
            eprintln!("Error: {message}");
            Ok(exit_codes::YQ_FAILURE)
        }
    }
}

/// The escapes yq reads in `--lua-prefix` and `--lua-suffix` (#6924): `\n`, `\r`, `\t`, `\\`, `\'` and `\"`.
/// Any other backslash stays.
fn unescape_lua_option(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let read = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('t') => Some('\t'),
                Some('\\') => Some('\\'),
                Some('\'') => Some('\''),
                Some('"') => Some('"'),
                _ => None,
            };
            if let Some(read) = read {
                chars.next();
                out.push(read);
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// yq's `--header-preprocess` (default true, #7025): whether the leading blank, comment, `%YAML`
/// and `---` lines of a YAML input are slurped as a header. A process-wide setting, as yq's own is
/// one of its decoder's preferences.
static HEADER_PREPROCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn run_yq_inner(mut args: YqCommand) -> Result<i32> {
    HEADER_PREPROCESS.store(args.header_preprocess, std::sync::atomic::Ordering::Relaxed);
    // #7025: yq's `--string-interpolation` is a process-wide setting of its lexer.
    succinctly::jq::set_yq_string_interpolation(args.string_interpolation);
    // #7025: yq's `--yaml-fix-merge-anchor-to-spec` is a process-wide setting of its traversal.
    succinctly::yaml::set_merge_anchor_to_spec(args.yaml_fix_merge_anchor_to_spec);

    // `-j` is real yq's deprecated `--tojson` (#1731): cobra prints the warning while parsing
    // flags, so before everything else (`--version` included), and the alias is applied after
    // flag parsing, so it wins over `-o` whichever came first.
    if args.tojson {
        eprintln!("Flag --tojson has been deprecated, please use -o=json instead");
        args.output_format = OutputFormat::Json;
    }

    // #7025: `--split-exp-file` is `--split-exp` read from a file. It wins over `--split-exp`, and an
    // empty file means no split at all (`--split-exp-file empty --split-exp X` prints normally), as in
    // yq v4.53.3.
    if let Some(path) = args.split_exp_file.take() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read split expression file: {}", path.display()))?;
        args.split_exp = (!text.is_empty()).then_some(text);
    }

    // #7040: the `eval` and `eval-all` subcommands, then #7027: what the first positional is,
    // before anything reads `filter` or `files`.
    resolve_subcommand(&mut args);
    resolve_positionals(&mut args);

    // #7025: `--security-disable-env-ops` and `--security-disable-file-ops`, for the whole run.
    let _security_scope = jq::enter_security_scope(
        args.security_disable_env_ops,
        args.security_disable_file_ops,
        args.security_enable_system_operator,
    );

    // yq's `-o` defaults to `auto` (#6703): the run's own input format, picked once from the first
    // file's extension (#4394). A `.json` file prints JSON; standard input, `.yaml`, `.yml` and any
    // other name print YAML. There is nothing to match under `-n`, `-R` or `--front-matter`, and an
    // explicit `-p` keeps the old YAML default (yq v4.53.3 says so in a deprecation warning, #5721).
    // Resolved here once, so everything below reads a concrete format; `OutputConfig::for_source`
    // still resolves it per source for a caller that builds one from an unresolved `Auto`.
    // `-p base64` / `-p uri`, or a first file named `*.base64` / `*.uri` under `-p auto` (#6925): each
    // input is decoded to one string and read as the JSON string holding it, so from here on the run
    // is a `-p json` run. `-p props` (or `*.properties`, `*.props`, `*.p`) reads each input as the
    // YAML text of its document, a `-p yaml` run. A file picked by its extension prints in the same
    // format (`-o auto`).
    // `-R` (a succinctly extension) reads raw lines whatever `-p` says, and `--front-matter` keeps
    // reading a file's front matter as YAML unless the format was asked for, as for a `*.json` file.
    let string_format = if args.raw_input
        || (args.front_matter.is_some() && args.input_format == InputFormat::Auto)
    {
        None
    } else {
        TranscodedInput::for_run(args.input_format, &get_input_files(&args))
    };
    TRANSCODED_INPUT.store(
        TranscodedInput::code(string_format),
        std::sync::atomic::Ordering::SeqCst,
    );
    if args.output_format == OutputFormat::Auto {
        let nothing_to_match = args.null_input || args.raw_input || args.front_matter.is_some();
        let json_input = args.input_format == InputFormat::Auto
            && resolve_run_input_format(InputFormat::Auto, &get_input_files(&args))
                == InputFormat::Json;
        let by_extension = args.input_format == InputFormat::Auto && !nothing_to_match;
        // `*.kyaml` and `*.ky` are read as YAML and printed as KYAML (#6925).
        let kyaml_input = by_extension
            && get_input_files(&args)
                .first()
                .and_then(|file| lowercase_extension(file))
                .is_some_and(|extension| matches!(extension.as_str(), "kyaml" | "ky"));
        args.output_format = match string_format {
            Some(TranscodedInput::Base64) if by_extension => OutputFormat::Base64,
            Some(TranscodedInput::Uri) if by_extension => OutputFormat::Uri,
            Some(TranscodedInput::Props) if by_extension => OutputFormat::Props,
            Some(TranscodedInput::Csv) if by_extension => OutputFormat::Csv,
            Some(TranscodedInput::Tsv) if by_extension => OutputFormat::Tsv,
            Some(TranscodedInput::Ini) if by_extension => OutputFormat::Ini,
            Some(TranscodedInput::Xml) if by_extension => OutputFormat::Xml,
            Some(TranscodedInput::Toml) if by_extension => OutputFormat::Toml,
            Some(_) => OutputFormat::Yaml,
            None if json_input && !nothing_to_match => OutputFormat::Json,
            None if kyaml_input => OutputFormat::Kyaml,
            None => OutputFormat::Yaml,
        };
    }
    // KYAML is YAML to the reader: every route below is the `-p yaml` one.
    if args.input_format == InputFormat::Kyaml {
        args.input_format = InputFormat::Yaml;
    }
    if let Some(format) = string_format {
        args.input_format = format.reads_as();
    }
    PROPS_ARRAY_BRACKETS.store(
        args.properties_array_brackets,
        std::sync::atomic::Ordering::SeqCst,
    );
    CSV_AUTO_PARSE.store(args.csv_auto_parse, std::sync::atomic::Ordering::SeqCst);
    TSV_AUTO_PARSE.store(args.tsv_auto_parse, std::sync::atomic::Ordering::SeqCst);
    INI_PRESERVE_QUOTES.store(
        args.ini_preserve_quotes,
        std::sync::atomic::Ordering::SeqCst,
    );
    TOML_OUTPUT.store(
        args.output_format == OutputFormat::Toml,
        std::sync::atomic::Ordering::SeqCst,
    );
    *XML_INPUT_OPTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(input_xml::XmlOptions {
        attribute_prefix: args.xml_attribute_prefix.clone(),
        content_name: args.xml_content_name.clone(),
        proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
        directive_name: args.xml_directive_name.clone(),
        keep_namespace: args.xml_keep_namespace,
        raw_token: args.xml_raw_token,
        skip_directives: args.xml_skip_directives,
        skip_proc_inst: args.xml_skip_proc_inst,
        strict: args.xml_strict_mode,
    });

    // `--unwrapScalar` as yq resolves it (#7093): its own value when given, else true for YAML and
    // properties output and false for every other. `raw_output` is the "given as true" the output
    // routes read; a `false` that names the default is the default, and the one that is not (YAML,
    // where a top-level scalar then prints as a node with its style and comments) is recorded in
    // limitations.md.
    let unwrap_scalar = args.unwrap_scalar.unwrap_or(matches!(
        args.output_format,
        OutputFormat::Yaml | OutputFormat::Props
    ));
    args.raw_output = args.unwrap_scalar == Some(true);

    // #6850: `-o=props|shell|csv|tsv|base64|uri` is the run's results through that format's
    // encoder, printed raw. The program is wrapped below, once it is parsed; from here on the run
    // is a YAML-output run with `-r`.
    // yq reads the separator as a Go `char`: one byte, checked while it parses the flags (#6922).
    let csv_separator = match args.csv_separator.as_bytes() {
        [byte] => char::from(*byte),
        other => anyhow::bail!(
            "invalid argument \"{0}\" for \"--csv-separator\" flag: [{0}] is not a valid character. Must be length 1 was {1}",
            args.csv_separator,
            other.len()
        ),
    };
    CSV_SEPARATOR.store(csv_separator as u8, std::sync::atomic::Ordering::SeqCst); // #6925
                                                                                   // #6922: yq's `@props` and `@csv` operators read the same flags as `-o=props` and `-o=csv`.
    jq::set_yq_encoder_prefs(jq::YqEncoderPrefs {
        properties_separator: args.properties_separator.clone(),
        properties_array_brackets: args.properties_array_brackets,
        csv_separator,
        unwrap_scalar,
        // `to_xml` indents by two whatever `-I` says, as yq's does.
        xml: XmlOptions {
            indent: 2,
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        },
    });
    jq::set_yq_text_decoder(yq_text_decoder); // #6998

    let output_encoder = match args.output_format {
        OutputFormat::Props => Some(YqOutputEncoder::Props {
            separator: args.properties_separator.clone(),
            array_brackets: args.properties_array_brackets,
            unwrap: unwrap_scalar,
        }),
        OutputFormat::Shell => Some(YqOutputEncoder::Shell(
            args.shell_key_separator.clone(),
            unwrap_scalar,
        )),
        OutputFormat::Csv => Some(YqOutputEncoder::Csv(csv_separator)),
        OutputFormat::Tsv => Some(YqOutputEncoder::Tsv),
        OutputFormat::Base64 => Some(YqOutputEncoder::Base64),
        OutputFormat::Uri => Some(YqOutputEncoder::Uri),
        OutputFormat::Lua => Some(YqOutputEncoder::Lua(Box::new(LuaOptions {
            prefix: unescape_lua_option(&args.lua_prefix),
            suffix: unescape_lua_option(&args.lua_suffix),
            unquoted: args.lua_unquoted,
            globals: args.lua_globals,
        }))),
        OutputFormat::Ini => Some(YqOutputEncoder::Ini),
        // A run that read TOML has its comments on the value nodes the encoder reads: the read wrote them there
        // (#7170), so they are the value nodes' own.
        OutputFormat::Toml => Some(YqOutputEncoder::Toml(
            if string_format == Some(TranscodedInput::Toml) {
                TomlCommentSource::Toml
            } else {
                TomlCommentSource::Yaml
            },
        )),
        OutputFormat::Kyaml => Some(YqOutputEncoder::Kyaml(
            usize::from(args.indent),
            args.unwrap_scalar == Some(true),
            !args.no_doc,
        )),
        OutputFormat::Xml => Some(YqOutputEncoder::Xml(Box::new(XmlOptions {
            indent: usize::from(args.indent),
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        }))),
        OutputFormat::Yaml | OutputFormat::Json | OutputFormat::Auto => None,
    };
    // #7093: YAML output with `--unwrapScalar=false` prints a scalar result as a node.
    WRAP_SCALARS.store(
        args.unwrap_scalar == Some(false)
            && output_encoder.is_none()
            && args.output_format == OutputFormat::Yaml,
        std::sync::atomic::Ordering::SeqCst,
    );
    // #7028: `--split-exp` names its files by the format the user asked for, which the rewrite to a
    // YAML-output run below hides for every encoder format.
    let split_exp_format = args.output_format;
    if output_encoder.is_some() {
        // Every encoder but KYAML's writes its own line ends (or none), so nothing is added after a result.
        // KYAML leaves the line end to the printer and keeps YAML's `---` between documents, which `-N`
        // removes as it does for YAML.
        // #6923: `-e` reads the value each encode saw, so start from a clean cell.
        jq::reset_output_encoder_truthy();
        let kyaml = args.output_format == OutputFormat::Kyaml;
        args.no_doc = args.no_doc || !kyaml;
        args.output_encoder_joins = !kyaml;
        args.output_format = OutputFormat::Yaml;
        args.raw_output = true;
    }

    // Handle --version
    if args.version {
        println!("succinctly-yq {}", env!("CARGO_PKG_VERSION"));
        return Ok(exit_codes::SUCCESS);
    }

    // Handle --build-configuration
    if args.build_configuration {
        output::print_build_configuration("yq");
        return Ok(exit_codes::SUCCESS);
    }

    // Get the filter expression
    let filter_str = if let Some(ref path) = args.from_file {
        // yq reads the file with every CRLF turned into LF (even inside a string literal) and
        // nothing else touched: a lone CR stays and is refused as whitespace (#5616).
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read filter file: {}", path.display()))?;
        if text.contains('\r') {
            text.replace("\r\n", "\n")
        } else {
            text
        }
    } else if let Some(ref expression) = args.expression {
        // #7025: `--expression` is the filter, and an empty one is the identity, as in yq.
        if expression.is_empty() {
            ".".to_string()
        } else {
            expression.clone()
        }
    } else {
        args.filter.clone().unwrap_or_else(|| ".".to_string())
    };

    // Get input files (with --from-file, the filter positional is an input file)
    let input_files = get_input_files(&args);

    // #7027: yq refuses files beside `-n` (`yq -n . d.yaml`), where this ignored them.
    if args.null_input && !input_files.is_empty() {
        anyhow::bail!("cannot pass files in when using null-input flag");
    }

    // #2648: `filename` reads the file's name as it was given on the command
    // line; with no file argument the input is stdin, which real yq names `-`.
    // `-n` reads nothing, so it has no file to name. Held for the whole run:
    // each per-file loop below picks its own entry.
    EMPTY_DOCUMENT_RUN.with(|run| run.set(false));
    let _file_names_scope = jq::enter_file_names_scope(if args.null_input {
        Vec::new()
    } else if input_files.is_empty() {
        vec!["-".to_string()]
    } else {
        input_files.clone()
    });

    // Validate flag compatibility
    if args.document.is_some() && args.raw_input {
        anyhow::bail!("--doc and --raw-input are incompatible");
    }

    if args.front_matter.is_some() {
        if args.document.is_some() {
            anyhow::bail!("--front-matter and --doc are incompatible");
        }
        if args.null_input {
            anyhow::bail!("--front-matter and --null-input are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--front-matter and --raw-input are incompatible");
        }
        if args.input_format == InputFormat::Json || string_format.is_some() {
            // Front matter is YAML by definition (the `---`-fenced header),
            // so `apply_front_matter` always forces `InputFormat::Yaml` once
            // a mode is set -- reject an explicit, contradictory
            // `--input-format json` instead of silently overriding it. A
            // transcoded format is read as JSON or YAML by now and is named as given (#6925).
            let given = string_format.map_or("json", TranscodedInput::name);
            anyhow::bail!("--front-matter and --input-format {given} are incompatible");
        }
        if args.front_matter == Some(FrontMatterMode::Extract) && args.inplace {
            // `extract` never captures a body to reattach (only `process`
            // does, see `apply_front_matter`), so `--inplace` would
            // overwrite the file with just the transformed front matter,
            // silently discarding everything after the closing fence.
            anyhow::bail!(
                "--front-matter=extract and --inplace are incompatible (would discard the file's body); use --front-matter=process instead"
            );
        }
        if args.front_matter == Some(FrontMatterMode::Process) {
            if args.slurp {
                anyhow::bail!("--front-matter=process and --slurp are incompatible");
            }
            // Only explicit `Json` is rejected now (#1493): front-matter
            // content is always forced to `InputFormat::Yaml`
            // (`apply_front_matter`), so `Auto` always resolves to `Yaml`
            // here too (`Self::for_source`) -- accepting it is no longer
            // the "silently slips through and wraps a JSON body in `---`
            // fences" bug this guard was written to close, since `Auto`
            // can no longer resolve to anything but `Yaml` in this
            // specific context.
            if args.output_format == OutputFormat::Json {
                anyhow::bail!(
                    "--front-matter=process requires YAML output (got -o/--output-format json)"
                );
            }
        }
    }

    if args.split_exp.is_some() {
        if args.slurp {
            anyhow::bail!("--split-exp and --slurp are incompatible");
        }
        if args.inplace {
            anyhow::bail!("--split-exp and --inplace are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--split-exp with --raw-input is not yet supported");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--split-exp and --front-matter are incompatible");
        }
    }

    if args.eval_all && args.inplace {
        // #7042: yq reads `-` as stdin, which has no file to write back to; refused before anything
        // is read, as the other `-i` routes do (#4367).
        if get_input_files(&args)
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }
    }
    if args.eval_all {
        if args.slurp {
            anyhow::bail!(
                "--eval-all and --slurp are incompatible: both combine inputs into a single evaluation"
            );
        }
        if args.raw_input {
            anyhow::bail!("--eval-all and --raw-input are incompatible");
        }
        if args.split_exp.is_some() {
            anyhow::bail!("--eval-all and --split-exp are incompatible");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--eval-all and --front-matter are incompatible");
        }
    }

    // #7052: `-n` evaluates against yq's empty node, which is what an input holding no document
    // reads as; the run is the one `printf '' | yq` is, whose empty document prints, serializes and
    // compares as yq's does (`yq -n .` is a blank line, `[.]` is `-`).
    NULL_INPUT_IS_EMPTY_STDIN.store(args.null_input, std::sync::atomic::Ordering::SeqCst);
    if args.null_input {
        args.null_input = false;
        args.raw_input = false;
        // yq's `-n` reads nothing, so `-p` has no input to read as (`yq -n -p=csv .` is a blank line).
        args.input_format = InputFormat::Yaml;
        TRANSCODED_INPUT.store(
            TranscodedInput::code(None),
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    // Parse the jq program (use Yq mode for extended identifier syntax like kebab-case)
    let mut program = jq::parse_program_with_mode_and_extensions(
        &filter_str,
        jq::ParserMode::Yq,
        args.jq_extensions,
    )
    .map_err(|e| anyhow::anyhow!("parse error: {e}"))?;

    // Parse variables
    let context = parse_variables(&args)?;

    // Substitute named variables (--arg/--argjson) and the $ARGS special
    // variable into the expression AST before evaluating, mirroring the jq
    // runner (see jq_runner.rs). Without this, filter references like `$g`
    // error as "undefined variable" even though the values were parsed (#284).
    //
    // #7616: yq has no `$ARGS` (`yq -n '[$ARGS] | length'` is `0`, as for any unbound name), so it
    // is bound only under `--jq-extensions`; without the flag it is an ordinary variable name, like
    // `$ENV` (`dollar_var_expr` in `parser.rs`).
    let args_value = build_args_var(&context);
    let mut all_vars: Vec<(&str, &OwnedValue)> =
        context.named.iter().map(|(k, v)| (k.as_str(), v)).collect();
    if args.jq_extensions {
        all_vars.push(("ARGS", &args_value));
    }
    program.expr = jq::substitute_vars(&program.expr, all_vars.iter().copied());

    // #1473: same compile-time function resolution the jq runner does, before
    // any document is read.
    //
    // Real yq has no `def` at all — its lexer rejects `def f: 42; f` outright
    // (`invalid input text`, verified against v4.53.3) — so succinctly's `def`
    // support is an extension here and ADR-0018's reference-fidelity rule sets
    // no expectation to match. Rejecting an unresolvable call up front is the
    // directionally yq-ish answer anyway, since yq rejects an unknown
    // identifier at lex time; the wording and exit code stay yq's own uniform
    // `Error: …` / 1, not jq's compile-error shape.
    //
    // No `ModuleLoader` here (yq has no module system), so unlike the jq
    // runner there is nothing that must run first; the only ordering
    // constraint is that `--jq-extensions` gating already happened, which it
    // did — a gated jq-only builtin is a *parse* error above, never a residual
    // `FuncCall` reaching this pass.
    //
    // Deliberately still the singular `resolve_func_calls` (first error only),
    // not `resolve_func_calls_all` (#2037): that split exists to match jq's
    // own `jq: N compile errors` count and per-call line numbers, and yq's
    // uniform `Error: …` wording has no count or per-call position to match
    // in the first place — real yq has no `def` at all (see above), so there
    // is no reference behaviour for "more than one unresolved call" to be
    // unfaithful to here. Reporting only the first is simply what this
    // extension has always done, not a shortcut #2037 introduced or one that
    // needs revisiting alongside it.
    if let Err(unresolved) = jq::resolve_func_calls(&mut program.expr) {
        anyhow::bail!("{unresolved}");
    }
    // #7019: read before the #5450 fold below, which moves a navigation inside an array, and before
    // the `-o` encoder is piped on.
    let results_have_no_document =
        crate::cli::yq_result_document::results_have_no_document(&program.expr);
    // #5450: `.a | [.[] | key]` is `[.a[] | key]`, whose key nodes keep their presentation. Not under
    // `--eval-all`, where an array collects every document's results into one (#4380).
    if !args.eval_all {
        if let Some(folded) = fold_nav_into_key_array(&program.expr) {
            program.expr = folded;
        }
    }

    // #7036: `--split-exp` encodes each result after naming it, in `write_split_result`.
    let mut split_encoder: Option<Expr> = None;
    if let Some(format) = output_encoder {
        let encode = Expr::Format(FormatType::YqOutput(format));
        if args.split_exp.is_some() {
            split_encoder = Some(encode);
        } else {
            program.expr = Expr::Pipe(vec![program.expr, encode].into());
        }
    }

    // Parse the --split-exp expression, if given, once up front, applying
    // the same --arg/--argjson/$ARGS substitution as the main filter --
    // otherwise a filename expression referencing `--arg`-provided values
    // (e.g. an output directory prefix) fails as an undefined variable even
    // though the same flag works for the main filter. `$index` is bound
    // separately, per output result (see `write_split_result`).
    let split_expr: Option<Expr> = args
        .split_exp
        .as_deref()
        .map(|s| {
            let mut expr = jq::parse_program_with_mode_and_extensions(
                s,
                jq::ParserMode::Yq,
                args.jq_extensions,
            )
            .map(|p| jq::substitute_vars(&p.expr, all_vars.iter().copied()))
            .map_err(|e| anyhow::anyhow!("parse error in --split-exp expression: {e}"))?;
            // #1473: the filename expression is a second, independently parsed
            // program, so it needs its own resolution pass -- the main
            // filter's says nothing about it.
            if let Err(unresolved) = jq::resolve_func_calls(&mut expr) {
                anyhow::bail!("{unresolved} in --split-exp expression");
            }
            Ok(expr)
        })
        .transpose()?;

    // Output configuration
    let mut output_config = OutputConfig::from_args(&args);
    // #7019: yq writes `---` only between results whose document index differs, and a result built
    // from a document's root or from nothing has index 0, as every other one of its kind does.
    // `-i` keeps the separators: without them a file of several documents is rewritten as one
    // (`length` over three becomes `3 3 3`, one string, when read back), which loses the documents
    // (ADR-0018: matching would corrupt the file; recorded in limitations.md).
    output_config.no_doc |= results_have_no_document && !args.inplace;
    // `-i` never writes ANSI to a file (#809), `--eval-all` included (#7042).
    if args.inplace {
        output_config.use_color = false;
    }

    // Set up output
    let stdout = std::io::stdout();
    // `--eval-all --inplace` collects the results to write them to the first file (#7042).
    let mut writer = LoudFlushWriter::new(if args.eval_all && args.inplace {
        OutSink::Buffer(Vec::new())
    } else {
        OutSink::Stdout(stdout.lock())
    });

    // yq --exit-status semantics: exit 1 unless some result is truthy.
    // Unlike jq (which inspects only the last output value), yq treats empty
    // output and all-falsy output alike as "no matches found".
    let mut any_truthy = false;

    // #1564: set by the default path / --split-exp when
    // `gather_input_sources` finds a later file that fails `--validate` --
    // rather than bailing immediately (losing the earlier files' already-
    // valid output, the bug this exists to fix), those two branches still
    // process/emit whatever passed and defer reporting the failure's exit
    // code until the shared tail below, after that output is written.
    let mut deferred_validate_exit_code: Option<i32> = None;

    // Uncaught evaluation errors. Evaluation continues past one, so the failure
    // is remembered here and turned into yq's exit 1 below (#355).
    let mut sink = ErrorSink::default();
    if args.on_error == Some(OnError::Continue) {
        sink.continue_past_program_errors();
    }
    // #1615: set when a streamed *identity* render was cut off part-way
    // through a document by a decode failure. Only the identity/P9 branches
    // can leave the output mid-document: they stream a container's structure
    // directly, so `a: 1\nb: ` is already written by the time the bad scalar
    // is reached, with no newline to close it. The *evaluated* branches
    // cannot -- `GenericResult`'s streamers report through `StreamStats`
    // without emitting a partial scalar, which is why an evaluated filter
    // still continues to the next document (#355) and only this flag stops
    // the loop. Declared here, before `stream_cursor!`, because a bare
    // identifier inside a `macro_rules!` resolves against definition-site
    // scope -- the same reason `sink` itself lives out here.
    // A `Cell`, not a plain `bool`: `stream_cursor!` expands in several
    // places where nothing downstream reads the flag (the `--inplace`
    // single-document arm has no loop to break out of), and a plain
    // assignment there is a dead store -- `unused_assignments` fires, which
    // `-D warnings` turns into a CI failure. `Cell::set` is a method call, so
    // the lint does not apply, and the flag stays one shared value.
    let stream_truncated = core::cell::Cell::new(false);

    // Check if expression contains split_doc - if so, each result is a separate document
    let has_split_doc = contains_split_doc(&program.expr);

    // #4380: `--eval-all` evaluates through the owned-value route, which
    // carries no `CommentTree`, so it drops every comment, anchor and style
    // even for `.`. For a filter real yq answers the same either way
    // (`eval_all_matches_per_document`) the run is rerouted through the plain
    // per-document route, which keeps all three -- once the owned-value route has
    // shown it would have succeeded. That evaluation is the contract being kept:
    // the bridge's nesting-depth, colliding-key and stray-comma refusals, a source
    // failing `--validate` ending the run before any output (#1564), and an
    // erroring document printing nothing at all, where the plain route would
    // print the documents before it. A run it fails hands its results and its
    // gathered sources on to the `--eval-all` branch below unchanged.
    //
    // Left on that branch regardless: JSON-sourced input (no comment or anchor to
    // keep, and the plain route spells `1e19` where `--eval-all` gives `1e+19`,
    // #2902).
    // `--eval-all` evaluates through the owned-value route, which runs no metadata pass: a
    // `tag =` there would be dropped without a word (#2796).
    if args.eval_all && writes_tag(&program.expr) {
        anyhow::bail!("tag = ... is not supported with --eval-all (#2796)");
    }
    let mut eval_all_pregathered: Option<(Vec<GatheredSource>, Option<i32>)> = None;
    let mut eval_all_results: Option<Vec<OwnedValue>> = None;
    let mut eval_all_per_document = false;
    // `-i` writes the one evaluation's results to the first file (#7042), so it never takes the
    // per-document rewrite.
    if args.eval_all
        && !args.inplace
        && !args.null_input
        && resolve_run_input_format(args.input_format, &input_files) == InputFormat::Yaml
        // #8054: or a `del()` of its own that selects by node metadata, which the owned value
        // answers with defaults and the per-document route resolves on each document's cursor.
        && (eval_all_matches_per_document(&program.expr)
            || eval_all_metadata_write_per_document(&program.expr))
    {
        let gathered = gather_input_sources(
            &input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
        )?;
        if gathered.1.is_none() {
            let all_docs = eval_all_documents(&gathered.0, args.document)?;
            let reported = sink.report_count();
            let _positions = source_positions::enter(&program.expr, &gathered.0);
            let _names = eval_all_names_scope();
            let query_result: QueryResult<'_, Vec<u64>> =
                jq::eval_documents_together::<Vec<u64>, YqSemantics>(&program.expr, &all_docs);
            let results = query_result_to_owned_values(query_result, &mut sink);
            if sink.report_count() == reported && sink.halted().is_none() {
                eval_all_per_document = true;
            } else {
                eval_all_results = Some(results);
            }
        }
        eval_all_pregathered = Some(gathered);
    }

    // M2/M2.5 streaming fast path: navigation queries stream results
    // directly from the document cursor, skipping the OwnedValue DOM (and
    // its IndexMap, which cannot represent duplicate mapping keys — #442).
    // Compact output always qualified; indented (pretty) output now does
    // too, since both the YAML- and JSON-target streamers are indent-aware.
    // This avoids building OwnedValue DOM for:
    // - Identity: `.`
    // - Field access: `.field`
    // - Index access: `.[0]`
    // - Iteration: `.[]`
    // - Chained navigation: `.field[0].name`
    //
    // Supports both JSON and YAML output formats.
    let is_identity = matches!(program.expr, Expr::Identity);
    // #978: `args.input_format` is the *raw*, unresolved CLI flag - it's
    // `Auto` whenever the user relies on `.json`-extension detection
    // instead of typing `--input-format json` explicitly, which
    // `resolve_input_format` (used everywhere else JSON input is handled)
    // still correctly resolves to `Json`. `mark_json_sourced_indices`
    // below needs that same resolution, not the raw flag, or a bare
    // `succinctly yq '.' file.json` (arguably the more common way to hit
    // this than the explicit flag) would still leak the #978 bug back in.
    //
    // #978 originally disabled M2 streaming outright for JSON input here
    // (`is_m2_streamable` used to `&& !any_input_is_json`), trading away
    // M2's performance *and* its incidental duplicate-key preservation
    // (#996) to fix a real bug: neither M2 streamer discarded a JSON
    // number's own decimal-point/exponent spelling the way the DOM path's
    // `to_owned_canonicalizing_numbers` does (`1.50` stayed `1.50`, `1e2` became
    // `100.0` instead of real yq's `100`). #996 fixed that at the source
    // instead — `YamlIndex::mark_json_sourced` (set below, right after
    // each M2-path `YamlIndex::build` call) makes `src/yaml/light.rs`'s
    // streaming formatters canonicalize a `Float` the same way the DOM
    // path already does, so M2 no longer needs to be disabled for JSON
    // input at all: it now gets *both* correct numbers and duplicate-key
    // preservation, matching real yq on both counts.
    let is_m2_streamable = can_use_m2_streaming(&program.expr);
    // #3475: an array of the document's own nodes (`[.users[] | select(.age > 30)]`) streams from
    // their cursors too, to stdout: the DOM route copied the whole sequence into an owned value
    // and a comment tree first. `--inplace` and `--slurp` keep their own gates. `--sort-keys`
    // sorts a flow mapping in the streamers and not on the DOM route, so it keeps the DOM route
    // for every document rather than only those without a comment.
    let streams_array_of_nodes = !args.sort_keys && is_array_of_nodes(&program.expr);
    // #5283: a query that is itself a `,` of M2-streamable branches streams too. The evaluator
    // already answers one as the nodes its branches name (`eval_comma_generic`, #1361), and the
    // DOM route they used to take rebuilt each as an `IndexMap`, collapsing a duplicate mapping
    // key that yq prints (`., .b` on `a: 1 / a: 2`) and raising on a colliding undecodable key
    // that `.` echoes (#2645). Stdout only: the in-place and slurp gates keep theirs. `-C` (#808,
    // `ColorSink::Colored`) and `-0` (`NulCheckedSink`, one result at a time) stream like any other
    // query, so neither flag sends a comma back to the DOM route (#5414).
    let comma_branches = top_level_comma_branches(&program.expr)
        .filter(|branches| branches.iter().all(|branch| can_use_m2_streaming(branch)));
    let is_m2_streamable_comma = comma_branches.is_some();
    // What each `stream_cursor!` evaluates and streams, in order: the branches of a streamed
    // comma, each as a query of its own (a node keeps what its cursor carries), else the query.
    let stream_branches: Vec<&Expr> = comma_branches.unwrap_or_else(|| vec![&program.expr]);
    let reorders_root_sequence = reorders_a_sequence(&program.expr);
    // #6986: the navigation in front of a `NAV | map(f)`, whose result prints in flow when the node
    // it maps is a flow-style one.
    let map_read_nav = split_map_read(&program.expr).map(|(nav, _)| nav);
    // #2276 code review (found live against this exact binary, on top of
    // #2262): `any_input_is_json` -- the same run-wide boolean #978
    // introduced and #996 later removed from `is_m2_streamable` above --
    // is reintroduced here, narrower this time: it gates only
    // `can_inplace_json_fast_path`/`can_inplace_yaml_fast_path` and
    // `can_slurp_fast_path` below, not `is_m2_streamable` itself (so the
    // plain stdout M2 path, `can_json_fast_path`/`can_yaml_fast_path`, is
    // untouched -- see why below).
    //
    // Neither M2 fast-path streamer (nor `YamlIndex`'s underlying
    // flow-sequence/flow-mapping grammar, which legitimately allows a
    // trailing `,` -- unlike JSON's) validates for a malformed stray/
    // trailing `,` the way `#2262`'s now-fixed
    // `to_owned_canonicalizing_numbers_at_depth` (the `--slurp`/
    // `--eval-all`/`--inplace` DOM bridge) does. Confirmed live before
    // this fix, both destructive and non-destructive:
    // ```console
    // $ printf '[1,]' > f.json && succinctly yq -i --input-format json '.' f.json; cat f.json
    // - 1                                              # WRONG -- file rewritten with a "healed" value
    // $ echo '[1,]' | succinctly yq --slurp --input-format json -o json '.'
    // [[1]]                                             # WRONG -- exit 0, no error
    // ```
    // real yq (`-i`) refuses and leaves the file byte-for-byte untouched;
    // `eval-all -p json` similarly rejects the array case outright.
    //
    // `#2262`'s own fix reaches only the *DOM* bridge
    // (`to_owned_canonicalizing_numbers_at_depth`) -- reached by
    // `--slurp`/`--inplace` only when `can_slurp_fast_path`/
    // `can_inplace_fast_path` is `false`, confirmed live: declining the
    // fast path for `--inplace` already routes through `parse_input`
    // (this same function) via the `else` arm a few hundred lines below,
    // and `--slurp`'s own `else` arm does too -- both correctly reject a
    // malformed document today when forced onto that arm by a
    // non-M2-streamable filter (`. + []`, `.[0]`). Declining the *fast*
    // path specifically for JSON-sourced input therefore closes this gap
    // completely for both, with no further changes needed to either
    // `else` arm.
    //
    // The plain stdout path (`can_json_fast_path`/`can_yaml_fast_path`)
    // is deliberately NOT gated by this: its own `else` arm is
    // `evaluate_yaml_direct_filtered` (`#1398`'s cursor-native evaluator,
    // used for every ordinary `succinctly yq --input-format json` filter
    // regardless of M2 eligibility, not just non-m2-streamable ones) --
    // which routes JSON through the identical `YamlIndex`/
    // `mark_json_sourced` flow-grammar path and has the *same* gap
    // (confirmed live: `succinctly yq --input-format json -o json '.[0]'`
    // on `[1,]` also wrongly returns `1` at exit 0, with no `--slurp`/
    // `--inplace` involved at all). Declining `can_json_fast_path`/
    // `can_yaml_fast_path` here would cost M2's performance for JSON
    // input with zero correctness gain, since the fallback shares the
    // identical validation gap -- a real, pre-existing issue, broader
    // than and independent of `#2276`'s `--slurp`/`--inplace` finding,
    // filed separately rather than folded in here.
    //
    // Since #4394 this is a property of the run's *decoder*, which real yq picks
    // from the first file's extension for every file, so there is no mixed-format
    // run left for a run-wide boolean to be conservative about: `a.yaml b.json`
    // is all YAML (and keeps the fast paths), `b.json a.yaml` is all JSON (and
    // fails on the YAML file). The collateral cost this comment used to spell
    // out -- a JSON file anywhere in a `-i` run collapsing a YAML file's
    // duplicate keys -- now arises only for a JSON *first* file, where yq has the
    // same decoder; pinned by
    // `test_yq_inplace_mixed_yaml_json_files_keeps_yaml_duplicate_keys_2276`.
    // One decoder serves the whole run (#4394), so this is a property of the
    // first file, not an `any` over all of them.
    let any_input_is_json =
        resolve_run_input_format(args.input_format, &input_files) == InputFormat::Json;
    // #2276 review: one shared term for the three JSON-declining gates
    // below (`can_inplace_json_fast_path`/`can_inplace_yaml_fast_path`/
    // `can_slurp_fast_path`) to `&&` in, rather than `&& !any_input_is_json`
    // copy-pasted into each one separately -- this crate's own "duplicated
    // predicates diverge silently" lesson (#106: three copies of one
    // predicate, one of them quadratic) applies just as much to a boolean
    // gate as to an algorithm: a future change to what "safe for this fast
    // path" means only needs one edit here instead of three kept in sync
    // by hand. Positively named (unlike `any_input_is_json` itself, which
    // reads naturally as `!any_input_is_json` at its own two other call
    // sites -- `is_m2_streamable`'s doc comment and `mark_json_sourced`'s
    // conditionals -- but awkwardly as a double negative at every gate
    // below).
    let fast_path_json_comma_safe = !any_input_is_json;
    // pretty_print isn't implemented by the cursor streamers, so it still
    // falls back to the DOM path, unchanged, rather than silently ignoring
    // the flag the way compact mode already does today. `sort_keys` and
    // `tab` (#733) are implemented directly by the cursor/lazy streamers —
    // see `IndentSpec` and the `sort_keys` parameter threaded through
    // `DocumentCursor::stream_json`/`stream_yaml` and `GenericResult::
    // stream_json`/`stream_yaml` — so routing them through the DOM would
    // needlessly reintroduce #442's duplicate-mapping-key collapse
    // (`OwnedValue::Object`'s `IndexMap` cannot represent duplicate keys).
    // pretty_print's DOM-path rendering is currently indistinguishable from
    // the default (style preservation doesn't exist yet — #707); routing it
    // through DOM now gives it a single seam to implement real
    // style-clearing against once #707 lands (#705).
    //
    // `can_stream_pretty_or_colored` gates every M2 fast path below,
    // stdout, `--slurp`, and `--inplace` alike: color, when requested, is
    // handled by `stream_maybe_colored` running the (still
    // duplicate-key-safe) cursor-streamed output through the existing
    // `colorize_yaml`/`colorize_json` re-lexers as it is written (#808),
    // rather than falling back to the DOM/IndexMap path that would collapse
    // duplicate mapping keys (#442, #748, #809).
    // `-c` (#7025) is written by the DOM emitter alone: none of the cursor streamers knows a
    // sequence indented by less than a whole step, so a `-c` run builds the document where the
    // same filter streams it. The name says what the gate was written for; this is the second
    // flag that keeps a run off the streamers.
    let can_stream_pretty_or_colored = !args.pretty_print
        && !args.yaml_compact_seq_indent
        && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    // `--ascii-output` no longer appears here (#1700). It used to gate the
    // whole disjunction (#1693) because no M2 JSON streamer could escape
    // non-ASCII, leaving the DOM path (`output_value`) as the only correct
    // renderer -- which cost the flag its duplicate mapping keys, since an
    // `OwnedValue::Object`'s `IndexMap` cannot represent them (#442/#748/
    // #809). That was a real, shipped data loss (`{"a":1,"a":2}` rendered
    // as `{"a":2}`), not merely a slower path.
    //
    // The escaping now happens at the sink instead, via `json_ascii!` at
    // every JSON write route in this file, so the streamers stay untouched
    // and `--ascii-output` keeps correct escaping and duplicate-key safety
    // at once. #1700 itself proposed threading an `ascii` flag into the
    // streamers; the sink adapter is sound for a stronger reason than any
    // such flag would be -- outside a string literal JSON's grammar admits
    // only ASCII, so every non-ASCII character in the stream is string
    // content by construction. See `AsciiEscapeWriter` (`src/jq/escape.rs`)
    // for that argument in full, and for why it also leaves
    // the streaming string writer's SIMD scan (`write_json_body_yq`'s,
    // #2663) compiled exactly as before.
    //
    // Extracted into one local (rather than repeating the expression at
    // `can_json_fast_path`, `can_inplace_json_fast_path`, and
    // `can_slurp_fast_path`'s JSON arm) per /code-review on #1693's own PR:
    // `can_slurp_fast_path` originally diverged from this exact predicate
    // because #1577 copied it by hand instead of sharing it.
    // `!output_config.raw_output` (#1715): none of the M2 JSON streamers
    // consult `raw_output` at all, so `-r` (which sets it, see
    // `OutputConfig::from_args`; `-0` and `-j` do not, #1996, #1731) fails to strip JSON string
    // quoting on this path -- unlike the DOM path's `output_value`, whose
    // `if config.raw_output { if let OwnedValue::String(s) = value ... }`
    // arm handles it correctly. Excluded from fast-path eligibility here
    // rather than fixed inside the streamers themselves: the real fix needs
    // `GenericResult::stream_json`/`YamlCursor::stream_json` to special-case
    // a lone string value the same way, which is nontrivial for the
    // multi-result evaluated case (`stream_json` owns the whole per-value
    // streaming+separator logic internally) -- this is the low-risk
    // direction the issue itself names, giving up the fast path's
    // performance advantage only for this one flag combination rather than
    // risk a wrong fix to the streamers. Same reasoning YAML never needed:
    // YAML's own scalar rendering is already unquoted by default (`-r`-like
    // even without `-r`), so `can_yaml_fast_path` never had this gap.
    let can_stream_json_output_style =
        !output_config.raw_output && (output_config.compact || can_stream_pretty_or_colored);
    let can_json_fast_path = (is_m2_streamable || streams_array_of_nodes || is_m2_streamable_comma)
        && can_stream_json_output_style
        && output_config.output_format == OutputFormat::Json
        && !args.null_input
        && !args.raw_input
        && !args.slurp
        && !args.inplace
        && args.front_matter.is_none()
        && split_expr.is_none()
        && !args.eval_all
        && context.named.is_empty();
    // #2606: unlike the JSON gate above, this one never OR's in
    // `output_config.compact` -- `-I0` no longer means "compact" for YAML
    // (it means 4-space indent, matching real yq's own go-yaml dependency),
    // so `can_stream_pretty_or_colored` (`!args.pretty_print`) alone
    // decides: `-P` always forces the DOM/style-clearing path regardless of
    // `-I`, and everything else still takes the fast path. Before this,
    // `-I0 -P` wrongly stayed on the fast path (`compact` was true), so
    // `-P` never reached its own style-clearing DOM route when combined
    // with `-I0` -- confirmed live, `-I0 -P` on flow-style input left it
    // as flow instead of expanding to block style the way real yq does.
    let can_yaml_fast_path = (is_m2_streamable || streams_array_of_nodes || is_m2_streamable_comma)
        && can_stream_pretty_or_colored
        && output_config.output_format == OutputFormat::Yaml
        && !args.null_input
        && !args.raw_input
        && !args.slurp
        && !args.inplace
        && args.front_matter.is_none()
        && split_expr.is_none()
        && !args.eval_all
        && context.named.is_empty();
    let can_fast_path = can_json_fast_path || can_yaml_fast_path;

    // `--inplace`'s own copy of the M2 gate (#478): identical conditions to
    // `can_json_fast_path`/`can_yaml_fast_path` above, but requiring
    // `args.inplace` instead of excluding it. Kept as a separate pair rather
    // than folding into the gate above because inplace output targets a
    // per-file buffer (then `fs::write`), not the shared stdout `writer`
    // the block below uses — the two loops have different write targets and
    // per-file `---` separator resets, so they stay as distinct branches
    // that happen to share the same underlying `stream_cursor!` macro. Color
    // no longer excludes the fast path here (#809): the inplace write loop
    // below passes `false` as `stream_cursor!`'s `$use_color` argument (and
    // shadows `output_config.use_color` to `false` for its own DOM-branch
    // writes), so `-C` reaching the fast path still never writes ANSI to
    // disk, but no longer forces a fallback to the duplicate-key-collapsing
    // DOM path either.
    // Shares `can_json_fast_path`'s `can_stream_json_output_style` above.
    //
    // `fast_path_json_comma_safe` (#2276, see its own doc comment above):
    // unlike `can_json_fast_path`/`can_yaml_fast_path`, this gate's `else`
    // arm is `parse_input_m2_parity` -- the DOM bridge #2262 fixed, now
    // depth-checked to match too (#2276 review) -- so declining it for
    // JSON-sourced input actually closes the comma-gap validation hole
    // rather than just moving it to an equally-unvalidated fallback.
    let can_inplace_json_fast_path = is_m2_streamable
        && fast_path_json_comma_safe
        && can_stream_json_output_style
        && output_config.output_format == OutputFormat::Json
        && !args.null_input
        && !args.raw_input
        && args.inplace
        && args.front_matter.is_none()
        && context.named.is_empty();
    // #2606: same reasoning as `can_yaml_fast_path` above -- `-I0` no
    // longer implies "compact" for YAML.
    let can_inplace_yaml_fast_path = is_m2_streamable
        && fast_path_json_comma_safe
        && can_stream_pretty_or_colored
        && output_config.output_format == OutputFormat::Yaml
        && !args.null_input
        && !args.raw_input
        && args.inplace
        && args.front_matter.is_none()
        && context.named.is_empty();
    let can_inplace_fast_path = can_inplace_json_fast_path || can_inplace_yaml_fast_path;

    // `--slurp`'s fast path (#478, extended to `-o=json` by #1577) is
    // narrower than the two gates above: scoped to plain identity only
    // (`is_identity`, not the broader `is_m2_streamable` set), since a
    // non-trivial filter over the slurped array needs real evaluation.
    // Color no longer excludes this gate either (#809): the call site wraps
    // `stream_yaml_sequence`/`stream_json_sequence` in `stream_maybe_colored`,
    // same as the stdout/inplace paths. Unlike the other gates above, this
    // one never OR's in `output_config.compact` for YAML -- preserved as-is
    // from before #1577.
    //
    // The JSON arm shares `can_json_fast_path`'s `can_stream_json_output_style`
    // above, which is what keeps all three JSON gates in step -- #1693 had to
    // fix each of them for `--ascii-output` separately before that local
    // existed, and #1700 then removed the flag from the predicate entirely
    // once the escaping moved to the sink. This route's own `json_ascii!`
    // wrap is on its `stream_json_sequence` call below.
    //
    // `fast_path_json_comma_safe` (#2276, see its own doc comment above):
    // same reasoning as `can_inplace_fast_path`'s identical addition --
    // this gate's `else` arm is `parse_input_m2_parity` too, so declining
    // here for JSON-sourced input actually closes the comma-gap hole.
    let can_slurp_fast_path = is_identity
        && fast_path_json_comma_safe
        && match output_config.output_format {
            OutputFormat::Json => can_stream_json_output_style,
            OutputFormat::Yaml => can_stream_pretty_or_colored,
            _ => false,
        }
        && !args.null_input
        && !args.raw_input
        && args.front_matter.is_none()
        && context.named.is_empty();

    // Indent width/unit for the fast path's streamers. YAML's width table
    // (`0 -> 4`, `1 -> 2`, `2..=9 -> n`, `>= 10 -> 2`; `--tab` always one
    // tab per level) is `IndentSpec::for_yaml`'s rule -- shared with
    // `OutputConfig::compute_indent_str`'s DOM-path equivalent above,
    // previously an independently hand-encoded copy of the identical
    // formula (#1685, #2606). JSON has no such table: `-I0` means
    // compact/flow and `-I1` genuinely means a literal 1-space step, for
    // both real yq and
    // succinctly today (verified live: `-I1 -o=json` indents 1/2/3 spaces
    // per level in real yq, not clamped) -- `--tab` still means one tab per
    // level regardless of format, so `json_indent` threads `args.tab`
    // through its own `unit` the same way `yaml_indent`'s does.
    let indent_unit: char = if args.tab { '\t' } else { ' ' };
    let yaml_indent = IndentSpec::for_yaml(args.indent, args.tab);
    let json_indent_spaces: usize = if args.tab { 1 } else { args.indent as usize };
    let json_indent = IndentSpec {
        width: json_indent_spaces,
        unit: indent_unit,
    };
    let sort_keys = args.sort_keys;

    // Helper macro to stream cursor results (avoiding closure borrow issues).
    // Defined here (rather than inside the `if can_fast_path` block below) so
    // both the stdout M2 path and `--inplace`'s fast path (#478) can reuse
    // it. `$is_yaml`/`$use_color` are threaded through explicitly rather than
    // closing over `can_yaml_fast_path`/`output_config.use_color` by name:
    // both of those differ per call site (`--inplace` always forces color
    // off, #809), and — unlike `yaml_doc_streamed`/`any_truthy`/`sink`,
    // which each call site's enclosing block declares fresh right before
    // invoking this macro — `output_config` already existed when this macro
    // was *defined*, so a `let output_config = ...` shadow introduced later,
    // at a given call site, is invisible to a bare (non-`$`) reference here:
    // `macro_rules!` resolves such free identifiers against whatever was in
    // scope at definition time, not at each expansion site. `$fragment:expr`
    // parameters don't have that problem — they always evaluate in the
    // caller's own scope — hence passing color as `$use_color:expr`.
    // `no_doc`/`nul_output` need the same `$fragment:expr`
    // treatment (#1699, #1701 code review), even though nothing currently
    // shadows either of them to a different value the way `--inplace` does for
    // `.use_color` (every `OutputConfig::for_source` copies both
    // through unchanged) -- a bare reference would only be safe by that
    // coincidence, and would silently read the wrong value the day
    // something *does* start varying one of them per source/file. Threaded
    // as one `$output_config:expr` (not three more individually-named bool
    // params) per repeated `/code-review` feedback on both issues: #1699
    // added one bool param this way, #1701 nearly added two more on top of
    // it, and every reviewer who looked at the growing positional-bool list
    // flagged the same risk -- a future call site transposing two same-typed
    // `bool` arguments compiles silently and inverts behavior. Reading the
    // three fields off one passed-by-caller-scope config value removes that
    // risk without losing the per-call-site-shadow safety `$use_color`
    // still needs its own parameter for (it, unlike these three, really is
    // overridden per call site).
    macro_rules! stream_cursor {
        ($cursor:expr, $writer:expr, $is_yaml:expr, $doc_streamed:expr, $use_color:expr, $output_config:expr) => {{
            let terminator = terminator_from_config(&$output_config);
            if $is_yaml {
                // M2 YAML path: YAML output streaming
                if is_identity {
                    // P9 path: stream directly without evaluation.
                    // `stream_yaml_as_document` (not `stream_yaml`) since
                    // `$cursor` here is the whole document being
                    // redisplayed as itself - its own trailing comment,
                    // if any, must be kept (#710).
                    //
                    // #1709: when the output is NUL-separated, the
                    // separator can't be written eagerly here -- real yq
                    // doesn't emit a document's `---` when that document's
                    // own (identity mode: only) result fails the NUL
                    // check, so the decision has to move inside
                    // `stream_maybe_colored`'s `NulChecked` sink, which
                    // only learns the outcome after rendering. Every other
                    // terminator keeps the existing eager write unchanged.
                    let nul_separator = if terminator == Terminator::Nul {
                        Some(DocSeparatorArgs {
                            doc_streamed: $doc_streamed,
                            no_doc: $output_config.no_doc,
                        })
                    } else {
                        emit_yaml_doc_separator(
                            $writer,
                            $doc_streamed,
                            true,
                            $output_config.no_doc,
                            terminator,
                        )?;
                        None
                    };
                    // No result ended here -- the terminator is written
                    // directly to `$writer` below, after the colorizer has
                    // closed its last span (#1708).
                    let header_only = $cursor.is_header_only_document();
                    let rendered = stream_maybe_colored(
                        $writer,
                        $use_color,
                        terminator,
                        nul_separator,
                        ColorSyntax::Yaml,
                        |out| {
                            $cursor.stream_yaml_as_document(out, yaml_indent, sort_keys)?;
                            // #5721: under `-0` the NUL replaces the header's line break.
                            if header_only && terminator == Terminator::Nul {
                                if let ColorSink::NulChecked(sink) = out {
                                    sink.drop_header_break();
                                }
                            }
                            Ok(())
                        },
                    )?;
                    // #1615: this identity/P9 branch skips evaluation, so it
                    // has no `StreamStats` to carry a diagnostic -- route the
                    // decode failure to the same sink the evaluated branch
                    // reaches via `absorb_stream_stats`.
                    if let Err(e) = rendered {
                        report_stream_decode_failure(&mut sink, &e);
                        stream_truncated.set(true);
                    } else {
                        // #2795 review: a header-only document's own
                        // verbatim header already ends in its own captured
                        // line break -- see `is_header_only_document`'s doc
                        // comment -- so adding this terminator on top would
                        // double-terminate it, printing a spurious blank
                        // line real yq never has.
                        if !header_only || terminator == Terminator::Nul {
                            terminator.write_io($writer)?;
                        }
                        // Streaming skips evaluation, so inspect the document
                        // value directly to keep `-e` falsy tracking (#178).
                        if args.exit_status {
                            any_truthy |= !$cursor.is_falsy();
                        }
                    }
                } else {
                    // M2 YAML path: evaluate and stream YAML results
                    //
                    // Collapsed via `discard_yq_partial_prefix` (#2392)
                    // immediately, before `produces_output()` below is ever
                    // consulted -- a `Partial(_, Break)` must answer `false`
                    // there just like a bare `Break` already does, not the
                    // unconditional `true` a raw `Partial` would give.
                    // #5283: a streamed comma is its branches, one `stream_cursor!` result each; only the
                    // first that produces output may write the document's `---`.
                    let mut doc_has_output = false;
                    let branch_results =
                        stream_branch_results(&stream_branches, $cursor, streams_array_of_nodes);
                    for result in branch_results {
                        // A throwaway flag once the document has output: `emit_yaml_doc_separator` sets it.
                        let mut comma_dummy = false;
                        let doc_streamed_ref: &mut bool = if doc_has_output {
                            &mut comma_dummy
                        } else {
                            $doc_streamed
                        };
                        // A comma that failed in a branch prints the diagnostic and nothing else, not even a
                        // document separator ahead of it (#5283); one expression keeps its own rule.
                        let produces_output = result.produces_output()
                            && !((is_m2_streamable_comma || streams_array_of_nodes)
                                && result.is_failure());
                        doc_has_output |= produces_output;
                        // `produces_output` is an exhaustive match on
                        // `GenericResult`, not a hand-maintained exclusion
                        // list — a halt/halt_error (#791) with no prior
                        // output (`GenericResult::Halt`) answers `false`
                        // there; an output-bearing halt
                        // (`GenericResult::Partial`) answers `true`.
                        // #1709: see the identity branch's own comment above --
                        // `result.produces_output()` predicts the STRUCTURE of
                        // the result, not whether its first NUL-checked result
                        // will actually survive, so a NUL-separated document's
                        // separator has to be decided lazily too. Still gated
                        // on `result.produces_output()` itself (#1709 code
                        // review): a document producing zero results must
                        // never offer a separator opportunity at all, colored
                        // or not -- the colored `NulChecked` arm of
                        // `stream_maybe_colored` writes the separator for an
                        // empty render, where the non-color arm does not,
                        // so an ungated `Some(..)` here wrote a stray `---`
                        // around an empty middle document even when nothing
                        // failed the NUL check at all. Live-verified regression:
                        // `-0 --colors 'select(.a != 2)'` over three documents
                        // whose middle one matches nothing.
                        let nul_separator = if terminator == Terminator::Nul {
                            produces_output.then_some(DocSeparatorArgs {
                                doc_streamed: doc_streamed_ref,
                                no_doc: $output_config.no_doc,
                            })
                        } else {
                            emit_yaml_doc_separator(
                                $writer,
                                doc_streamed_ref,
                                produces_output,
                                $output_config.no_doc,
                                terminator,
                            )?;
                            None
                        };
                        // #1708: the per-result terminator write runs *inside*
                        // this render callback, so it goes through the sink's
                        // `write_result_terminator`: when colorizing, that
                        // closes whatever color span is open at the result's
                        // end before writing the real terminator. The
                        // non-colored path writes the real terminator
                        // directly.
                        // #4926: a sort/reverse/unique of the document's own sequence keeps the
                        // comment block above it, which the items' streaming has no node to read.
                        let reordered_head =
                            reorders_root_sequence && matches!(result, GenericResult::LazySeq(_));
                        // #6986: a `map` over a flow-style node is written in flow, as yq writes
                        // it: width 0 is the streamers' flow layout (`IndentSpec::is_compact`).
                        let result_indent = if matches!(result, GenericResult::LazySeq(_))
                            && map_read_nav.as_ref().is_some_and(|nav| {
                                flow_collection_target(nav.as_ref(), $cursor).is_some()
                            }) {
                            IndentSpec {
                                width: 0,
                                unit: yaml_indent.unit,
                            }
                        } else {
                            yaml_indent
                        };
                        let stats = stream_maybe_colored(
                            $writer,
                            $use_color,
                            terminator,
                            nul_separator,
                            ColorSyntax::Yaml,
                            |out| {
                                if reordered_head {
                                    $cursor
                                        .stream_reordered_sequence_head(out)
                                        .map_err(StreamFailure::from)?;
                                }
                                result
                                    .stream_yaml_terminating::<_, YqSemantics>(
                                        out,
                                        result_indent,
                                        sort_keys,
                                        // #5721: a header-only document's own line break ends
                                        // it; a NUL replaces that break.
                                        Some(&mut |w: &mut ColorSink<'_, _>| {
                                            w.end_header_only_result(terminator)
                                        }),
                                        |w| w.write_result_terminator(terminator),
                                    )
                                    .map_err(StreamFailure::from)
                            },
                        )?;
                        // `GenericResult::stream_yaml` reports a decode failure
                        // through `stats.error`, not by failing, so the outer
                        // `Result` is only ever `Ok` here. Handled rather than
                        // `unwrap_or_default()`ed anyway (#1615): defaulting would
                        // discard the diagnostic and exit 0, re-creating the exact
                        // silent swallow this change closes, if a future streamer
                        // ever did return `Decode` from this arm.
                        let stats = match stats {
                            Ok(stats) => stats,
                            Err(e) => {
                                report_stream_decode_failure(&mut sink, &e);
                                stream_truncated.set(true);
                                Default::default()
                            }
                        };
                        any_truthy |= stats.any_truthy;
                        absorb_stream_stats(&mut sink, &stats);
                        // #1615: an evaluated result can be a *container* holding
                        // an undecodable scalar, in which case the cursor stream
                        // is already part-written when it fails -- same truncation
                        // the identity branches produce, so it needs the same
                        // stop. Gated on `truncated`, never on `stats.error`: an
                        // ordinary uncaught error writes nothing to `out`, so it
                        // leaves nothing unterminated; the caller ends the run on
                        // one the program raised (`eval_error_ends_run!`, #2810).
                        if stats.truncated {
                            stream_truncated.set(true);
                        }
                        if stream_truncated.get() {
                            break;
                        }
                    }
                }
            } else {
                // M2 path: JSON output streaming
                if is_identity {
                    // P9 path: stream directly without evaluation
                    // See the YAML identity branch above (#1615).
                    let rendered = stream_maybe_colored(
                        $writer,
                        $use_color,
                        terminator,
                        None,
                        ColorSyntax::Json,
                        |sink| {
                            json_ascii!($output_config.ascii_output, sink, |out| {
                                // Explicit `DocumentCursor::stream_json(...)`
                                // (not `$cursor.stream_json::<_, YqSemantics>(...)`): this
                                // macro body is shared by both `YamlCursor`
                                // and `JsonCursor` call sites, and only
                                // `YamlCursor` has an *inherent* method of
                                // this name (its own public
                                // `YamlCursor::stream_json`, unrelated to
                                // #1576's `JsonConvention` parameter) --
                                // inherent methods win method-call-syntax
                                // resolution over the trait unconditionally,
                                // so `$cursor.stream_json::<_, YqSemantics>(...)` would silently
                                // pick a different, 3-argument method there.
                                // The explicit trait call always reaches
                                // `DocumentCursor::stream_json` for both
                                // cursor types.
                                DocumentCursor::stream_json(
                                    &$cursor,
                                    out,
                                    json_indent,
                                    sort_keys,
                                    JsonConvention::Preserve,
                                )
                            })
                        },
                    )?;
                    if let Err(e) = rendered {
                        report_stream_decode_failure(&mut sink, &e);
                        stream_truncated.set(true);
                    } else {
                        terminator.write_io($writer)?;
                        // Streaming skips evaluation, so inspect the document
                        // value directly to keep `-e` falsy tracking (#178).
                        if args.exit_status {
                            any_truthy |= !$cursor.is_falsy();
                        }
                    }
                } else {
                    // M2 path: evaluate and stream results
                    //
                    // Collapsed via `discard_yq_partial_prefix` (#2392); this
                    // branch never calls `produces_output()` (the 4th
                    // `stream_maybe_colored` arg below is a hardcoded
                    // `None`), so there's no ordering constraint here beyond
                    // preceding `stream_json` itself.
                    // #5283: see the YAML arm above.
                    let branch_results =
                        stream_branch_results(&stream_branches, $cursor, streams_array_of_nodes);
                    for result in branch_results {
                        let stats = stream_maybe_colored(
                            $writer,
                            $use_color,
                            terminator,
                            None,
                            ColorSyntax::Json,
                            |sink| {
                                json_ascii!($output_config.ascii_output, sink, |out| {
                                    result
                                        .stream_json::<_, YqSemantics>(
                                            out,
                                            json_indent,
                                            sort_keys,
                                            JsonConvention::Preserve,
                                            |w| {
                                                // `Colored` feeds the raw
                                                // terminator byte to JSON's
                                                // colorizer (#1709, #808),
                                                // `Direct` writes it, and
                                                // `NulChecked` needs the dispatch
                                                // to trigger its per-result flush.
                                                // `dispatch_result_terminator`
                                                // (not `write_result_terminator`
                                                // directly) since `--ascii-output`
                                                // wraps `w` in `AsciiEscapeWriter`
                                                // here, which has no
                                                // `ColorSink`-specific methods of
                                                // its own.
                                                w.dispatch_result_terminator(terminator)
                                            },
                                        )
                                        .map_err(StreamFailure::from)
                                })
                            },
                        )?;
                        // See the YAML branch above (#1615).
                        let stats = match stats {
                            Ok(stats) => stats,
                            Err(e) => {
                                report_stream_decode_failure(&mut sink, &e);
                                stream_truncated.set(true);
                                Default::default()
                            }
                        };
                        any_truthy |= stats.any_truthy;
                        absorb_stream_stats(&mut sink, &stats);
                        // #1615: an evaluated result can be a *container* holding
                        // an undecodable scalar, in which case the cursor stream
                        // is already part-written when it fails -- same truncation
                        // the identity branches produce, so it needs the same
                        // stop. Gated on `truncated`, never on `stats.error`: an
                        // ordinary uncaught error writes nothing to `out`, so it
                        // leaves nothing unterminated; the caller ends the run on
                        // one the program raised (`eval_error_ends_run!`, #2810).
                        if stats.truncated {
                            stream_truncated.set(true);
                        }
                        if stream_truncated.get() {
                            break;
                        }
                    }
                }
            }
        }};
    }

    // #2810: real yq stops at the first error the program raises and reads no further document or
    // file, keeping what the earlier ones already printed. A decode failure (`stream_truncated`),
    // a resource cap and a `halt` are not that kind of error and have their own handling.
    macro_rules! eval_error_ends_run {
        () => {
            sink.halted().is_none() && !stream_truncated.get() && sink.ends_run_since(0)
        };
    }

    if can_fast_path {
        // M2 streaming fast path: evaluate expression and stream results directly
        // Track global document index across all files for --doc filtering
        let mut global_doc_index: usize = 0;
        // Whether any document has produced YAML output yet — drives `---`
        // separator placement between documents (#175).
        let mut yaml_doc_streamed = false;

        if input_files.is_empty() {
            let fmt = resolve_input_format(args.input_format, None);
            let (yaml_bytes, fmt, had_bom) = read_input_noting_empty_document(
                read_stdin()?,
                fmt,
                &input_files,
                0,
                args.front_matter.is_some(),
                true,
            )
            .unwrap_or_else(|| (Vec::new(), fmt, false));
            // #1616: a `-p json` document's invalid UTF-8, for JSON output.
            let yaml_bytes = substitute_json_utf8(yaml_bytes, fmt, args.output_format);
            if let Some(code) = yaml_validate_guard(&yaml_bytes, fmt, args.validate, None) {
                return Ok(code);
            }
            let (mut yaml_bytes, had_bom) = settle_bom_source(yaml_bytes, had_bom);
            let mut index = if fmt == InputFormat::Json {
                // #2279: see `evaluate_yaml_direct_filtered`'s own call.
                // #2839: several top-level values are several documents.
                let (index, stream) = build_json_sourced_streaming(&yaml_bytes)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                if let Some(stream) = stream {
                    yaml_bytes = stream;
                }
                index
            } else {
                build_yq_source(&yaml_bytes, had_bom)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?
            };
            // #2795: `-N` also drops the `---` lines of the first
            // document's verbatim header, as real yq does.
            if args.no_doc {
                index.suppress_header_doc_markers();
            }
            // #4987: yq's rendering of a mapping expands only an alias `<<` source.
            index.render_merges_through_aliases_only();
            note_synthesized_empty(&mut index); // #5008

            // #1350/#2486: `--sort-keys` has no soundness pass on the M2
            // fast path below -- fall back to the DOM evaluator (via
            // `program.expr`, so any M2-streamable filter gets its own
            // correct evaluation here, not just identity) for this whole
            // input, which already gets it right. `index` is already built
            // (this check costs nothing extra); the fallback itself is a
            // second parse of `yaml_bytes`, paid only where it is taken.
            if needs_dom_fallback(
                sort_keys,
                output_config.output_format,
                &index,
                &program.expr,
                &yaml_bytes,
            ) {
                // The fallback parses `yaml_bytes` again, so the first index is not kept beside it.
                drop(index);
                let doc_filter = args.document.map(|target| (target, global_doc_index));
                // Single stdin input, no further reads to filter -- unlike
                // the per-file loop's identical call below, `global_doc_index`
                // is never consulted again after this `return`.
                let _num_docs = stream_yaml_sort_keys_alias_fallback(
                    &mut writer,
                    &yaml_bytes,
                    &program.expr,
                    doc_filter,
                    &mut sink,
                    &output_config,
                    FallbackStreamState {
                        strip_style: args.pretty_print,
                        sort_keys,
                        doc_streamed: &mut yaml_doc_streamed,
                        any_truthy: &mut any_truthy,
                        after_bom: had_bom,
                    },
                )?;
                writer.flush()?;
                if let Some(code) = sink.halted() {
                    return Ok(code);
                }
                // No `write_terminator` here (unlike the P9 fast path's own
                // identity branch below): `output_value`, which
                // `stream_yaml_sort_keys_alias_fallback` calls per result,
                // already writes its own terminator after each one -- an
                // extra call here double-terminated every result (caught by
                // this fix's own tests). A sort of a mapping reports its refusal (a repeated
                // key) through the sink, which the exit code has to see (#4386).
                return Ok(run_exit_code(&sink, args.exit_status, any_truthy));
            }

            let root = index.root(&yaml_bytes);

            // Output each document using M2 streaming
            match root.value() {
                YamlValue::Sequence(mut docs) => {
                    while let Some((cursor, rest)) = docs.uncons_cursor() {
                        // Apply --doc filter if specified
                        let should_process = args
                            .document
                            .map_or(true, |target| global_doc_index == target);
                        if should_process {
                            stream_cursor!(
                                cursor,
                                &mut writer,
                                can_yaml_fast_path,
                                &mut yaml_doc_streamed,
                                output_config.use_color,
                                output_config
                            );
                            // #1615: a truncated identity render has no
                            // newline closing it, so continuing would weld the
                            // next document's `---` onto the cut-off line --
                            // producing output that reads back as valid YAML
                            // with a fabricated value (`b: ---`), which is
                            // worse than the silent `null` this change
                            // replaces. Real yq aborts the whole run on this
                            // input anyway.
                            if sink.halted().is_some() || stream_truncated.get() {
                                break;
                            }
                            if eval_error_ends_run!() {
                                break;
                            }
                        }
                        global_doc_index += 1;
                        docs = rest;
                    }
                }
                _ => {
                    // Single document case. Defensive fallback only: the root
                    // cursor (bp_pos 0) always reports the virtual document
                    // sequence, so documents — including #175 `---` separator
                    // handling — go through the Sequence arm above.
                    if args.document.is_none() || args.document == Some(0) {
                        if is_identity {
                            // P9 path for identity on single doc
                            let streamed_ok = if can_yaml_fast_path {
                                // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code, see the tolerated lines below"
                                // No result ended here -- `write_terminator`
                                // below writes directly, after the colored text (#1708).
                                stream_or_report(
                                    &mut writer,
                                    output_config.use_color,
                                    terminator_from_config(&output_config),
                                    &mut sink,
                                    ColorSyntax::Yaml, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                    |out| root.stream_yaml_document(out, yaml_indent, sort_keys),
                                )?
                            } else {
                                stream_or_report(
                                    &mut writer,
                                    output_config.use_color,
                                    terminator_from_config(&output_config),
                                    &mut sink,
                                    ColorSyntax::Json, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                    |sink| {
                                        json_ascii!(output_config.ascii_output, sink, |out| {
                                            root.stream_json_document(out, json_indent, sort_keys)
                                        })
                                    },
                                )?
                            };
                            if streamed_ok {
                                write_terminator(&mut writer, &output_config)?;
                                // `root` is the virtual document sequence; falsiness
                                // lives on the actual document value (#178).
                                if args.exit_status {
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    any_truthy |= root.first_child().is_some_and(|c| !c.is_falsy());
                                    // patchcov: coverage end
                                }
                            }
                        } else {
                            // M2 path: need to get the actual document cursor
                            if let Some(doc_cursor) = root.first_child() {
                                stream_cursor!(
                                    doc_cursor,
                                    &mut writer,
                                    can_yaml_fast_path,
                                    &mut yaml_doc_streamed,
                                    output_config.use_color,
                                    output_config
                                );
                            }
                        }
                    }
                }
            }
        } else {
            let run_input_format = resolve_run_input_format(args.input_format, &input_files);
            'm2_files: for (file_index, file_path) in input_files.iter().enumerate() {
                // #2839: yq stops reading at a stream's bad value, so later files are never read.
                if json_stream_tail_error_pending() {
                    break;
                }
                // #2427: `file_index` is a per-file constant on this path -- each
                // file is evaluated independently, so there is no combined
                // array whose top-level index could stand in for it. Real yq
                // stamps the number on every node as it decodes the file
                // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
                // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
                // on both binaries because of it.
                let path = Path::new(file_path);
                if is_drained_stdin_file_argument(path) {
                    continue;
                }
                // A later file's read failure can fire after `writer`
                // already buffered real output from earlier files in this
                // same loop (review of #1673, same class as the
                // `yaml_validate_guard`/`YamlIndex::build` returns just
                // below) -- `flush_then_err` keeps this error as the
                // reported one even if the flush also fails.
                let (yaml_bytes, fmt, had_bom) = match read_file(path) {
                    Ok(bytes) => match read_input_noting_empty_document(
                        bytes,
                        // #4394: the first file's extension decides for all of them.
                        run_input_format,
                        &input_files,
                        file_index,
                        args.front_matter.is_some(),
                        glue_leading_marker_for(args.eval_all, file_index),
                    ) {
                        Some(read) => read,
                        None => continue,
                    },
                    Err(e) => return flush_then_err(&mut writer, e),
                };
                // #5721: entered once the file is read, which is when the run learns whether
                // its document is the synthesized empty one (that has no file to name).
                let _file_index_scope = file_index_scope_for(file_index);
                // #1616: see the stdin block above.
                let yaml_bytes = substitute_json_utf8(yaml_bytes, fmt, args.output_format);
                if let Some(code) =
                    yaml_validate_guard(&yaml_bytes, fmt, args.validate, Some(file_path))
                {
                    // Sibling of jq_runner.rs's identical fix (#1563): a
                    // later file's validation failure can fire after
                    // `writer` already buffered real output from earlier
                    // files in this same `'m2_files` loop. The halt case
                    // just above (`break 'm2_files`) reaches this
                    // function's own tail `writer.flush()?` by falling
                    // through; this early `return` doesn't, and used to
                    // rely on `writer`'s `Drop` impl instead -- which
                    // silently swallows a flush error rather than
                    // propagating it.
                    writer.flush()?;
                    return Ok(code);
                }
                // #2279: see `evaluate_yaml_direct_filtered`'s own call.
                let (mut yaml_bytes, had_bom) = settle_bom_source(yaml_bytes, had_bom);
                let built = if fmt == InputFormat::Json {
                    build_json_sourced_streaming(&yaml_bytes).map(|(index, stream)| {
                        if let Some(stream) = stream {
                            yaml_bytes = stream;
                        }
                        index
                    })
                } else {
                    build_yq_source(&yaml_bytes, had_bom)
                };
                let mut index = match built {
                    Ok(index) => index,
                    Err(e) => {
                        let e = anyhow::anyhow!("YAML parse error in {file_path}: {e}");
                        return flush_then_err(&mut writer, e);
                    }
                };
                if args.no_doc {
                    index.suppress_header_doc_markers(); // #2795, see the stdin site
                }
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008

                // #1350/#2486: see the stdin branch's identical check above
                // for the full rationale.
                if needs_dom_fallback(
                    sort_keys,
                    output_config.output_format,
                    &index,
                    &program.expr,
                    &yaml_bytes,
                ) {
                    // The fallback parses `yaml_bytes` again, so the first index is not kept beside it.
                    drop(index);
                    let doc_filter = args.document.map(|target| (target, global_doc_index));
                    let num_docs = stream_yaml_sort_keys_alias_fallback(
                        &mut writer,
                        &yaml_bytes,
                        &program.expr,
                        doc_filter,
                        &mut sink,
                        &output_config,
                        FallbackStreamState {
                            strip_style: args.pretty_print,
                            sort_keys,
                            doc_streamed: &mut yaml_doc_streamed,
                            any_truthy: &mut any_truthy,
                            after_bom: had_bom,
                        },
                    )?;
                    global_doc_index += num_docs;
                    if sink.halted().is_some() || stream_truncated.get() || eval_error_ends_run!() {
                        break 'm2_files;
                    }
                    continue 'm2_files;
                }

                let root = index.root(&yaml_bytes);

                match root.value() {
                    YamlValue::Sequence(mut docs) => {
                        while let Some((cursor, rest)) = docs.uncons_cursor() {
                            // Apply --doc filter if specified
                            let should_process = args
                                .document
                                .map_or(true, |target| global_doc_index == target);
                            if should_process {
                                stream_cursor!(
                                    cursor,
                                    &mut writer,
                                    can_yaml_fast_path,
                                    &mut yaml_doc_streamed,
                                    output_config.use_color,
                                    output_config
                                );
                                // Halt outranks every remaining document and
                                // file (#791): without this, a `halt` nested
                                // inside `first(...)`/`last(...)`/a computed
                                // index — the only shapes that reach the M2
                                // path with a halt at all, see
                                // `can_use_m2_streaming` — would keep
                                // streaming further documents and files
                                // instead of stopping immediately.
                                // #1615: see the `Sequence` arm's note above.
                                if sink.halted().is_some()
                                    || stream_truncated.get()
                                    || eval_error_ends_run!()
                                {
                                    break 'm2_files;
                                }
                            }
                            global_doc_index += 1;
                            docs = rest;
                        }
                    }
                    _ => {
                        // Single document case. Defensive fallback only: the
                        // root cursor (bp_pos 0) always reports the virtual
                        // document sequence, so documents — including #175
                        // `---` separator handling — go through the Sequence
                        // arm above.
                        let should_process = args
                            .document
                            .map_or(true, |target| global_doc_index == target);
                        if should_process {
                            if is_identity {
                                // P9 path for identity on single doc
                                let streamed_ok = if can_yaml_fast_path {
                                    // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code, see the tolerated lines below"
                                    // No result ended here -- `write_terminator`
                                    // below writes directly, after the colored text (#1708).
                                    stream_or_report(
                                        &mut writer,
                                        output_config.use_color,
                                        terminator_from_config(&output_config),
                                        &mut sink,
                                        ColorSyntax::Yaml, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                        |out| {
                                            root.stream_yaml_document(out, yaml_indent, sort_keys)
                                        },
                                    )?
                                } else {
                                    stream_or_report(
                                        &mut writer,
                                        output_config.use_color,
                                        terminator_from_config(&output_config),
                                        &mut sink,
                                        ColorSyntax::Json, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                        |sink| {
                                            json_ascii!(output_config.ascii_output, sink, |out| {
                                                root.stream_json_document(
                                                    out,
                                                    json_indent,
                                                    sort_keys,
                                                )
                                            })
                                        },
                                    )?
                                };
                                if streamed_ok {
                                    write_terminator(&mut writer, &output_config)?;
                                    // `root` is the virtual document sequence;
                                    // falsiness lives on the actual document
                                    // value (#178).
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    if args.exit_status {
                                        any_truthy |=
                                            root.first_child().is_some_and(|c| !c.is_falsy());
                                    }
                                    // patchcov: coverage end
                                }
                            } else {
                                // M2 path: need to get the actual document cursor
                                if let Some(doc_cursor) = root.first_child() {
                                    stream_cursor!(
                                        doc_cursor,
                                        &mut writer,
                                        can_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        output_config.use_color,
                                        output_config
                                    );
                                    // See the matching check in the `Sequence` arm above.
                                    // #1615 adds the truncation term.
                                    if sink.halted().is_some()
                                        || stream_truncated.get()
                                        || eval_error_ends_run!()
                                    {
                                        break 'm2_files;
                                    }
                                }
                            }
                        }
                        global_doc_index += 1;
                    }
                }
            }
        }
    } else if args.eval_all && !eval_all_per_document {
        let reports_before_eval_all = sink.report_count();
        // Handle --eval-all: evaluate the filter once over the list of every
        // document of every file, exposing `file_index`/`fileIndex`/`fi`
        // (#715). Input-gathering mirrors --slurp's DOM path (all_docs
        // collection), but tracks each document's origin file and
        // within-file document index alongside it, and evaluates via
        // `eval_documents_together` -- which builds one context-list entry
        // per document rather than handing the expression an array of them
        // (#2427). `--front-matter` is rejected in combination above, so
        // every gathered body is `None` here.
        let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
            Some(gathered) => gathered,
            None => gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
            )?,
        };
        if let Some(code) = validate_exit_code {
            // #1564: --eval-all combines every source into one evaluation
            // (see below), so a partial set missing the file that failed
            // (and everything after it) can't stand in for "every file
            // combined" -- bail before evaluating anything, unlike the
            // per-file-independent paths this issue actually fixes.
            return Ok(code);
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
            .map(|(_, format, ..)| output_basis_format(&args, &input_files, *format));
        let uniform_format = match source_formats.next() {
            Some(first) if source_formats.all(|f| f == first) => first,
            _ => InputFormat::Yaml,
        };
        let output_config = output_config.for_source(&args, uniform_format);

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
        let results = match eval_all_results.take() {
            Some(results) => results,
            None => {
                let all_docs = eval_all_documents(&input_sources, args.document)?;
                let _positions = source_positions::enter(&program.expr, &input_sources);
                let _names = eval_all_names_scope();
                let query_result: QueryResult<'_, Vec<u64>> =
                    jq::eval_documents_together::<Vec<u64>, YqSemantics>(&program.expr, &all_docs);
                query_result_to_owned_values(query_result, &mut sink)
            }
        };

        // #4380: a merge of the documents (`. as $x ireduce ({}; . * $x)`) keeps what each document
        // says about its nodes; the replay is used when it gives the value the evaluator gave.
        let merged_tree = (results.len() == 1 && args.document.is_none() && !args.null_input)
            .then_some(())
            .filter(|()| reshape_presentation::merge_idiom(&program.expr))
            .and_then(|()| eval_all_documents_with_trees(&input_sources))
            .and_then(|docs| reshape_presentation::trace_eval_all_merge(&program.expr, &docs))
            .filter(|(value, _)| *value == results[0])
            // The comments only: a merge keeps the left node's style and takes the right's in places that
            // are not modelled here, and the printer without a tree was block style throughout.
            .map(|(value, tree)| {
                strip_presentation_style(
                    &value,
                    &reshape_presentation::without_flow_collection_comments(tree),
                )
            });
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        for (i, result) in results.iter().enumerate() {
            let wants_doc_separator = !has_split_doc
                && output_config.output_format == OutputFormat::Yaml
                && !output_config.no_doc
                && results.len() > 1;
            let mut doc_streamed = i > 0;
            let separator = if has_split_doc {
                // The filter explicitly marks its outputs as separate
                // documents (`split_doc`); route through the same state
                // machine every other output path uses for that, or no
                // separator is ever written here at all. Deferred into
                // `output_value` under `-0`, same as every other arm here.
                split_doc_state.write_separator(&mut writer, &output_config)?
            } else if wants_doc_separator && i > 0 && !output_config.nul_output {
                // `---` BETWEEN results (not before the first) -- deliberately
                // different from --slurp's no-separator convention, since
                // eval-all is explicitly a multi-document-stream feature (#715).
                // Same `---`-must-start-on-its-own-line fix as
                // `emit_yaml_doc_separator`/`SplitDocState::write_separator`
                // (#1701 code review): the previous result's own
                // `write_terminator` call (inside `output_value` below)
                // might have written `\0`/nothing rather than `\n`.
                //
                // Skipped under `-0` (#1709 code review): a NUL-checked
                // result can still fail `output_value`'s own check, and
                // writing this eagerly would leave a stray `---` for a
                // document whose own content never made it out -- same bug
                // class the M2 streaming path's `PendingSeparator` exists
                // to close. `output_value` writes it lazily instead, below,
                // once its own check has passed.
                write_doc_separator_marker(&mut writer, terminator_from_config(&output_config))?;
                None
            } else {
                (wants_doc_separator && output_config.nul_output).then_some(DocSeparatorArgs {
                    doc_streamed: &mut doc_streamed,
                    no_doc: output_config.no_doc,
                })
            };
            any_truthy |= !matches!(result, OwnedValue::Null | OwnedValue::Bool(false));
            output_value(
                &mut writer,
                result,
                merged_tree.as_ref().unwrap_or(&CommentTree::empty()),
                &output_config,
                separator,
            )?;
        }
        // #7042: `-i` with `--eval-all` writes the results of the one evaluation to the first file and
        // leaves the others as they are, as yq does. A halt or a reported error keeps the file as it
        // was (#1615), and so does a YAML file with a complex mapping key (#3463) that would be
        // written back without it.
        if args.inplace && !args.null_input {
            let Some(first) = input_files.first() else {
                anyhow::bail!("--inplace requires at least one file argument");
            };
            let output = writer.take_buffered()?;
            if sink.halted().is_none() && sink.report_count() == reports_before_eval_all {
                if resolve_run_input_format(args.input_format, &input_files) != InputFormat::Json {
                    let original = std::fs::read(first)
                        .with_context(|| format!("failed to read file: {first}"))?;
                    let after_bom = original.starts_with(b"\xEF\xBB\xBF");
                    refuse_yaml_complex_keys_for_inplace(&original, first, after_bom)?;
                }
                std::fs::write(first, &output)
                    .with_context(|| format!("failed to write to file: {first}"))?;
            }
        }
    } else if let Some(split_expr) = split_expr.as_ref() {
        // Handle --split-exp: write each result to its own file (named by
        // evaluating `split_expr` against it, with `$index` bound to its
        // zero-based output index) instead of stdout. `--front-matter` is
        // rejected in combination above, so no extraction step is needed
        // here; the input-gathering below otherwise mirrors the standard
        // path at the bottom of this function.
        let mut output_index: i64 = 0;
        let mut written_split_files = SplitFiles::new(split_exp_format, split_encoder.clone());

        if args.null_input {
            let results = evaluate_input(&OwnedValue::Null, &program.expr, &mut sink)?;
            // Snapshotted before the loop: if the *main* filter already
            // halted after producing several values (e.g. `1,2,3,halt`),
            // `results` is the full legitimate pre-halt prefix and every
            // element still owes its file — `sink.halted()` must not be
            // misread as "this iteration halted" until a *new* halt (from
            // this batch's own split-filename evaluation) actually occurs
            // (#791, mirrors `write_split_result`'s own `halted_before`).
            let halted_before_batch = sink.halted().is_some();
            // No source to match against `--null-input` (#1493): real yq's
            // own `-o=auto` here still defaults to Yaml (confirmed live),
            // matching `Self::for_source`'s own "nothing to match" arm.
            let null_input_output_config = output_config.for_source(&args, InputFormat::Yaml);
            for (at, result) in results.iter().enumerate() {
                any_truthy |= !matches!(result, OwnedValue::Null | OwnedValue::Bool(false));
                // #7053: the results of a null input are one document's.
                write_split_result(
                    result,
                    &CommentTree::empty(),
                    split_expr,
                    SplitPosition {
                        output_index,
                        first_in_doc: at == 0,
                    },
                    &null_input_output_config,
                    &mut written_split_files,
                    &mut sink,
                )?;
                output_index += 1;
                // #7036: see the `'files` loop below.
                if written_split_files.run_ended {
                    break;
                }
                // halt/halt_error (#791) outranks writing any further split
                // files, but only once introduced during this batch.
                if !halted_before_batch && sink.halted().is_some() {
                    break;
                }
            }
        } else {
            // `--front-matter` is rejected in combination above, so every
            // gathered body is `None` here.
            let (input_sources, validate_exit_code) = gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
            )?;
            // #1564: unlike --eval-all/--slurp, each file's split output is
            // already written independently of the others (the loop below)
            // -- process whatever passed and report the failure once done,
            // instead of losing every earlier file's already-valid output.
            deferred_validate_exit_code = validate_exit_code;

            let mut global_doc_index: usize = 0;
            'files: for (bytes, format, _, after_bom, file_index) in &input_sources {
                // #2839: see the `'m2_files` loop.
                if json_stream_tail_error_pending() {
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
                let file_output_config = output_config
                    .for_source(&args, output_basis_format(&args, &input_files, *format));
                // Split-exp output files carry real comments when written
                // as YAML, same as the main output path (#710) -- resolved
                // per-file now, not the invocation-wide default (#1493).
                let need_comments = file_output_config.output_format == OutputFormat::Yaml;
                let (doc_results, num_docs) = evaluate_yaml_direct_filtered(
                    bytes,
                    &program.expr,
                    doc_filter,
                    &mut sink,
                    DirectEvalOptions {
                        need_comments,
                        strip_style: args.pretty_print,
                        sort_keys: output_config.sort_keys,
                        mark_json_sourced: *format == InputFormat::Json,
                        stop_at_error: true,
                        after_bom: *after_bom,
                    },
                )?;
                global_doc_index += num_docs;
                for results in doc_results {
                    // See the --null-input arm above: a halt already
                    // present when this document's batch starts
                    // means every element of `results` is a
                    // legitimate pre-halt prefix that still owes its
                    // file, so only a *new* halt (from this batch's
                    // own split-filename evaluation) should stop the
                    // loop early (#791).
                    let halted_before_batch = sink.halted().is_some();
                    for (at, (result, comments)) in results.iter().enumerate() {
                        any_truthy |= !matches!(result, OwnedValue::Null | OwnedValue::Bool(false));
                        write_split_result(
                            result,
                            comments,
                            split_expr,
                            SplitPosition {
                                output_index,
                                first_in_doc: at == 0,
                            },
                            &file_output_config,
                            &mut written_split_files,
                            &mut sink,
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
        }
    } else if args.null_input {
        // Handle --null-input. No source to resolve `Auto` against
        // (#1493): real yq's own `-o=auto` here still defaults to Yaml
        // (confirmed live), matching `Self::for_source`'s "nothing to
        // match" arm.
        let output_config = output_config.for_source(&args, InputFormat::Yaml);
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        let results = evaluate_input(&OwnedValue::Null, &program.expr, &mut sink)?;
        // #5439: a `load` over a null input still prints what the file it read looked like.
        let null_tree = (results.len() == 1
            && matches!(results[0], OwnedValue::Array(_) | OwnedValue::Object(_))
            && reshape_presentation::needed(&program.expr))
        .then(|| {
            reshape_presentation::trace(&program.expr, &(OwnedValue::Null, CommentTree::empty()))
        })
        .flatten()
        .filter(|(traced, _)| *traced == results[0])
        .map(|(_, tree)| tree);
        for result in results {
            let split_separator = split_doc_state.write_separator(&mut writer, &output_config)?;
            any_truthy |= !matches!(&result, OwnedValue::Null | OwnedValue::Bool(false));
            output_value(
                &mut writer,
                &result,
                null_tree.as_ref().unwrap_or(&CommentTree::empty()),
                &output_config,
                split_separator,
            )?;
        }
    } else if args.raw_input {
        // Handle --raw-input: read each line as a string instead of
        // parsing as YAML. Same "nothing to resolve `Auto` against" case
        // as `--null-input` above (#1493) -- a raw line is never
        // parsed/detected as YAML or JSON.
        let output_config = output_config.for_source(&args, InputFormat::Yaml);
        let input_content = if input_files.is_empty() {
            read_stdin_string()?
        } else {
            let mut content = String::new();
            for file_path in &input_files {
                let file_content = if is_stdin_file_argument(Path::new(file_path)) {
                    String::from_utf8(read_stdin_file_argument()?)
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
            let results = evaluate_input(&slurped, &program.expr, &mut sink)?;
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(&mut writer, &output_config)?;
                any_truthy |= !matches!(&result, OwnedValue::Null | OwnedValue::Bool(false));
                output_value(
                    &mut writer,
                    &result,
                    &CommentTree::empty(),
                    &output_config,
                    split_separator,
                )?;
            }
        } else {
            // Without --slurp, process each line independently
            for line in input_content.lines() {
                let input = OwnedValue::String(line.to_string().into());
                let results = evaluate_input(&input, &program.expr, &mut sink)?;
                for result in results {
                    let split_separator =
                        split_doc_state.write_separator(&mut writer, &output_config)?;
                    any_truthy |= !matches!(&result, OwnedValue::Null | OwnedValue::Bool(false));
                    output_value(
                        &mut writer,
                        &result,
                        &CommentTree::empty(),
                        &output_config,
                        split_separator,
                    )?;
                }
                // halt/halt_error (#791) outranks evaluating any further lines.
                if sink.halted().is_some() {
                    break;
                }
            }
        }
    } else if args.slurp {
        // Handle --slurp: collect all documents from all inputs into an array

        // Collect input sources. `--front-matter` (extract only here; process
        // mode is rejected above since a slurped array can't reattach a body
        // per input file) is applied before validation, since the raw
        // file bytes (e.g. Markdown) aren't valid standalone YAML.
        let (input_sources, validate_exit_code) = gather_input_sources(
            &input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
        )?;
        if let Some(code) = validate_exit_code {
            // #1564: --slurp combines every source into one array (see
            // below), so a partial set can't stand in for "the slurped
            // array of every file" -- bail before evaluating anything,
            // unlike the per-file-independent paths this issue fixes.
            return Ok(code);
        }

        if can_slurp_fast_path {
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
            for (bytes, _format, _, after_bom, _) in input_sources {
                // #2276: no `mark_json_sourced()` call here anymore --
                // `can_slurp_fast_path` now requires `!any_input_is_json`
                // (see its own doc comment), so every source reaching this
                // branch is genuine YAML; `_format` is unused here for that
                // reason (still threaded through so the loop's tuple shape
                // matches `input_sources`'s own type unchanged).
                // No `suppress_header_doc_markers` here (#2795): a slurped
                // array streams its documents as elements, never as
                // documents, so no header is ever printed on this path.
                let mut index = build_yq_source(&bytes, after_bom)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008
                parsed_sources.push((bytes, index));
            }

            let mut cursors = Vec::new();
            let mut global_doc_index: usize = 0;
            for (bytes, index) in &parsed_sources {
                let root = index.root(bytes);
                match root.value() {
                    YamlValue::Sequence(mut docs) => {
                        while let Some((cursor, rest)) = docs.uncons_cursor() {
                            let should_process = args
                                .document
                                .map_or(true, |target| global_doc_index == target);
                            if should_process {
                                cursors.push(cursor);
                            }
                            global_doc_index += 1;
                            docs = rest;
                        }
                    }
                    _ => {
                        // Defensive fallback only, matching the stdout/inplace
                        // M2 paths: the root cursor always reports the virtual
                        // document sequence, so real documents go through the
                        // Sequence arm above.
                        let should_process = args
                            .document
                            .map_or(true, |target| global_doc_index == target);
                        if should_process {
                            if let Some(doc_cursor) = root.first_child() {
                                cursors.push(doc_cursor);
                            }
                        }
                        global_doc_index += 1;
                    }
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
                    &mut writer,
                    output_config.use_color,
                    terminator_from_config(&output_config),
                    &mut sink,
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
                    &mut writer,
                    output_config.use_color,
                    terminator_from_config(&output_config),
                    &mut sink,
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
                write_terminator(&mut writer, &output_config)?;
            }
        } else {
            // #1493: resolve `Auto` against the uniform format of every
            // source, if they all agree (confirmed live: an all-JSON slurp
            // renders JSON, an all-YAML slurp renders YAML). A genuinely
            // mixed-format slurp falls back to Yaml, the same "nothing
            // single to match" treatment as `--null-input` above -- real
            // yq's own mixed-format `-o=auto --slurp` renders each element
            // in its own source format, a much deeper per-element behavior
            // this fix doesn't attempt to replicate (pinned as a known gap
            // in the test suite).
            let mut source_formats = input_sources
                .iter()
                .map(|(_, format, ..)| output_basis_format(&args, &input_files, *format));
            let uniform_format = match source_formats.next() {
                Some(first) if source_formats.all(|f| f == first) => first,
                _ => InputFormat::Yaml,
            };
            let output_config = output_config.for_source(&args, uniform_format);

            let mut all_docs: Vec<OwnedValue> = Vec::new();

            // Parse all inputs and collect documents
            let mut global_doc_index: usize = 0;
            for (bytes, format, _, after_bom, _) in &input_sources {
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
            let results = evaluate_input(&slurped, &program.expr, &mut sink)?;
            let mut split_doc_state = SplitDocState::new(has_split_doc);
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(&mut writer, &output_config)?;
                any_truthy |= !matches!(&result, OwnedValue::Null | OwnedValue::Bool(false));
                output_value(
                    &mut writer,
                    &result,
                    &CommentTree::empty(),
                    &output_config,
                    split_separator,
                )?;
            }
        }
    } else if args.inplace {
        // Handle --inplace: process each file and write back to it
        if input_files.is_empty() {
            anyhow::bail!("--inplace requires at least one file argument");
        }
        // #4367: yq reads `-` as stdin, which has no file to write back to; it does not count as
        // one (`yq -i . -`: "write in place flag only applicable when giving an expression and
        // at least one file"). Refusing it also stops the result being written to a file named `-`.
        if input_files
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }

        let mut global_doc_index: usize = 0;
        let run_input_format = resolve_run_input_format(args.input_format, &input_files);
        'inplace_files: for (file_index, file_path) in input_files.iter().enumerate() {
            // #2427: `file_index` is a per-file constant on this path -- each
            // file is evaluated independently, so there is no combined
            // array whose top-level index could stand in for it. Real yq
            // stamps the number on every node as it decodes the file
            // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
            // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
            // on both binaries because of it.
            let path = Path::new(file_path);
            if is_drained_stdin_file_argument(path) {
                continue;
            }
            // #4394: the first file's extension decides for all of them.
            let resolved_format = run_input_format;
            let Some((raw_bytes, resolved_format, had_bom)) = read_input_noting_empty_document(
                read_file(path)?,
                resolved_format,
                &input_files,
                file_index,
                args.front_matter.is_some(),
                glue_leading_marker_for(args.eval_all, file_index),
            ) else {
                continue;
            };
            // #5721: entered once the file is read, which is when the run learns whether
            // its document is the synthesized empty one (that has no file to name).
            let _file_index_scope = file_index_scope_for(file_index);
            let (input_bytes, format, front_matter_body) =
                apply_front_matter(raw_bytes, resolved_format, args.front_matter, file_path)?;
            // #1616: `-i` rewrites the file with the substitution only when
            // its output is JSON.
            let input_bytes = substitute_json_utf8(input_bytes, format, args.output_format);
            if let Some(code) =
                yaml_validate_guard(&input_bytes, format, args.validate, Some(file_path))
            {
                return Ok(code);
            }

            // #3463: a YAML-sourced file with a complex mapping key would be
            // written back with that key spelled `""`. Refused before either
            // route runs, so the file stays byte-identical.
            if format != InputFormat::Json {
                refuse_yaml_complex_keys_for_inplace(&input_bytes, file_path, had_bom)?;
            }

            let mut output_buffer = Vec::new();
            // #1615: a decode failure must leave the file byte-identical, the
            // way the *materializing* `--inplace` path already does (`-i '.a =
            // 5'` on an undecodable scalar raises and does not touch the file)
            // and the way real yq does on every filter. The streamed path
            // reports through `sink` and keeps going, so it would otherwise
            // reach the `fs::write` below and commit a truncated buffer --
            // strictly worse than the silent `b: ""` this whole change
            // replaces, because it destroys the user's own data. Compared
            // rather than a bool so *any* diagnostic raised while building
            // this file's buffer protects it, not only the streamed ones.
            let reports_before_file = sink.report_count();
            let program_errors_before_file = sink.program_error_count();
            // Reset per file, not just per run: `--inplace` keeps editing the
            // remaining files after one fails, so a flag left set by an
            // earlier file would break the *next* file's document loop on its
            // first iteration -- committing a buffer holding only that file's
            // first document and silently dropping the rest. (The stdout paths
            // need no such reset: their truncation break leaves the whole run
            // via `break 'm2_files`, and the stdin branch has no file loop at
            // all.)
            stream_truncated.set(false);

            // `--inplace` never writes ANSI to disk (#809): shadow
            // `output_config` for the rest of this file's write so the DOM
            // branch below sees `use_color: false` regardless of `-C` (the
            // fast-path branch instead passes `false` explicitly as
            // `stream_cursor!`'s `$use_color` argument — a bare
            // `output_config.use_color` reference inside that macro would
            // resolve against the *original*, unshadowed binding, since
            // `output_config` already existed when the macro was defined).
            // Forcing color off here also closes a live bug: compact mode
            // (`-I0`) already took the fast path unconditionally (the
            // `compact ||` gate short-circuits before color is checked),
            // and nothing forced color off on that path, so
            // `-C -I0 --inplace` wrote raw ANSI bytes straight into the
            // file. Also resolves `Auto` against this file's own format
            // (#1493) -- the fast paths above require `output_format ==
            // Json`/`== Yaml` exactly, so `Auto` always reaches this slow
            // DOM branch regardless, same pre-existing scope limit as
            // `--slurp`'s fast path.
            let mut output_config =
                output_config.for_source(&args, output_basis_format(&args, &input_files, format));
            output_config.use_color = false;

            // halt/halt_error (#791): tracks whether any *real* evaluated
            // content (not a speculatively pre-written `---` separator or
            // front-matter fence) made it into `output_buffer`, so the
            // write-back guard below can tell "this file was never really
            // considered" apart from "the buffer merely has some bytes in
            // it" — see the guard's own comment for why that distinction
            // matters.
            let any_real_output = if can_inplace_fast_path {
                // M2 streaming fast path (#478): stream cursor results
                // directly into this file's buffer, skipping the OwnedValue
                // DOM (and its IndexMap, which cannot represent duplicate
                // mapping keys) the same way the stdout M2 path above does.
                //
                // #2276: no `mark_json_sourced()` call here anymore --
                // `can_inplace_fast_path` now requires `!any_input_is_json`
                // (see its own doc comment), so `format` is never `Json`
                // for any file reaching this branch.
                let mut index = build_yq_source(&input_bytes, had_bom)
                    .map_err(|e| anyhow::anyhow!("YAML parse error in {file_path}: {e}"))?;
                if args.no_doc {
                    index.suppress_header_doc_markers(); // #2795, see the stdin site
                }
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008
                let root = index.root(&input_bytes);

                {
                    let mut buf_writer = BufWriter::new(&mut output_buffer);
                    // `---` separators start fresh per file, unlike the
                    // stdout path where they persist across all input files.
                    let mut yaml_doc_streamed = false;

                    match root.value() {
                        YamlValue::Sequence(mut docs) => {
                            while let Some((cursor, rest)) = docs.uncons_cursor() {
                                let should_process = args
                                    .document
                                    .map_or(true, |target| global_doc_index == target);
                                if should_process {
                                    stream_cursor!(
                                        cursor,
                                        &mut buf_writer,
                                        can_inplace_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        false,
                                        output_config
                                    );
                                    // halt/halt_error (#791): matches the DOM
                                    // `--inplace` branch below — stop
                                    // streaming further documents into this
                                    // file, but still let the shared
                                    // write-back-then-break-'inplace_files
                                    // logic after this `if`/`else` run, so
                                    // the prefix already streamed is still
                                    // committed to disk.
                                    if sink.halted().is_some() {
                                        break;
                                    }
                                    // #1615: same reasoning as the halt break
                                    // above. Once a document has been cut off
                                    // mid-value there is no newline to close
                                    // it, so continuing would weld the next
                                    // document's `---` onto the truncated
                                    // line. The buffer is discarded by the
                                    // write-back guard either way; stopping
                                    // keeps it from growing a fabricated
                                    // value first.
                                    if stream_truncated.get() {
                                        break;
                                    }
                                }
                                global_doc_index += 1;
                                docs = rest;
                            }
                        }
                        _ => {
                            // Single document case. See the stdout M2 path's
                            // identical fallback above: the root cursor
                            // always reports the virtual document sequence,
                            // so real documents go through the Sequence arm.
                            let should_process = args
                                .document
                                .map_or(true, |target| global_doc_index == target);
                            if should_process {
                                if is_identity {
                                    // #1615: a bare `map_err(|_| "Write
                                    // error")` here would collapse a `Decode`
                                    // into exactly the message-less error
                                    // `StreamFailure` exists to escape -- and
                                    // would leave `sink` unmarked, so the
                                    // write-back guard above would still
                                    // commit the truncated buffer.
                                    let streamed = if can_inplace_yaml_fast_path {
                                        root.stream_yaml_document(
                                            &mut FmtWriter(&mut buf_writer),
                                            yaml_indent,
                                            sort_keys,
                                        )
                                    } else {
                                        json_ascii!(
                                            output_config.ascii_output,
                                            &mut FmtWriter(&mut buf_writer),
                                            |out| root.stream_json_document(
                                                out,
                                                json_indent,
                                                sort_keys
                                            )
                                        )
                                    };
                                    match streamed {
                                        Ok(()) => {}
                                        Err(StreamFailure::Decode(e)) => {
                                            report_stream_decode_failure(&mut sink, &e);
                                        }
                                        Err(StreamFailure::Fmt) => {
                                            anyhow::bail!("Write error")
                                        }
                                    }
                                    write_terminator(&mut buf_writer, &output_config)?;
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    if args.exit_status {
                                        any_truthy |=
                                            root.first_child().is_some_and(|c| !c.is_falsy());
                                    }
                                    // patchcov: coverage end
                                } else if let Some(doc_cursor) = root.first_child() {
                                    stream_cursor!(
                                        doc_cursor,
                                        &mut buf_writer,
                                        can_inplace_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        false,
                                        output_config
                                    );
                                }
                            }
                            global_doc_index += 1;
                        }
                    }
                    buf_writer.flush()?;
                }
                // This branch never pre-writes speculative separator/fence
                // bytes (front matter forces the DOM branch below, and its
                // own `---` separators are only emitted after a document has
                // actually streamed real content), so the buffer's emptiness
                // already reflects whether any real output happened.
                !output_buffer.is_empty()
            } else {
                // Two routes to the same `Vec<Vec<ResultWithComments>>`,
                // picked by the file's *resolved* format (#1349).
                //
                // A YAML-sourced file goes through
                // `evaluate_yaml_direct_filtered`, the cursor-native
                // evaluator the stdout path has always used, so `--inplace`
                // finally preserves what every other route does: comments,
                // flow style, anchor marks, and #711's alias value sync.
                // Before this, `-i '.a = 99'` on `a: &x 1\nb: *x` wrote
                // `b: 1` where the identical query on stdout wrote `b: *x` --
                // the same filter silently producing a different *value*
                // depending on whether it edited the file or printed it.
                //
                // JSON-sourced files deliberately stay on the materializing
                // `parse_input_m2_parity` route. `evaluate_yaml_direct_filtered`
                // builds a `YamlIndex`, which accepts `[1,]` as a YAML flow
                // sequence, so rerouting them would reopen exactly the hole
                // #2276 closed (see
                // `test_yq_inplace_fast_path_rejects_trailing_comma_leaves_file_untouched_2276`).
                // JSON carries no comments, anchors or block style, so it
                // gives up nothing by staying put.
                let (doc_results, is_multi_doc) = if format == InputFormat::Json {
                    // #2276: `parse_input_m2_parity`, not plain `parse_input`
                    // -- this is `--inplace`'s own DOM fallback, reached
                    // exactly when its M2 fast path declines JSON-sourced
                    // input.
                    let inputs = parse_input_m2_parity(&input_bytes, format, had_bom)?;
                    // Count matching docs for multi-doc separator logic
                    let matching_docs: usize = if let Some(target_doc) = args.document {
                        usize::from(
                            (global_doc_index..global_doc_index + inputs.len())
                                .contains(&target_doc),
                        )
                    } else {
                        inputs.len()
                    };
                    let mut collected = Vec::new();
                    for (local_idx, input) in inputs.iter().enumerate() {
                        let current_doc_index = global_doc_index + local_idx;
                        // Apply --doc filter if specified
                        if let Some(target_doc) = args.document {
                            if current_doc_index != target_doc {
                                continue;
                            }
                        }
                        let results = evaluate_input(input, &program.expr, &mut sink)?;
                        // A JSON-sourced result has no presentation to carry:
                        // the empty tree is exactly what `output_value`
                        // received here before #1349.
                        collected.push(
                            results
                                .into_iter()
                                .map(|v| (v, CommentTree::empty()))
                                .collect::<Vec<ResultWithComments>>(),
                        );
                        // halt/halt_error (#791): evaluate no further
                        // documents in this file. `evaluate_yaml_direct_filtered`
                        // makes the same check internally for the YAML arm.
                        if sink.halted().is_some() {
                            break;
                        }
                    }
                    global_doc_index += inputs.len();
                    (collected, matching_docs > 1)
                } else {
                    // #1749's colliding-key guard. Since #2519 the
                    // cursor-native evaluator raises on a complex-key
                    // collision itself wherever it materializes the
                    // mapping; this walk covers the filters that merge the
                    // keys *before* any display-keyed map exists
                    // (`to_entries | from_entries`) -- see the function's
                    // own doc comment.
                    //
                    // Keys only, no values: the cursor-native route
                    // materializes each result itself and raises any
                    // value-level decode error on its own, so this walk has
                    // nothing to add there. An earlier cut reused
                    // `parse_input_m2_parity` for this instead and paid a
                    // second full materialization of the document for it --
                    // 2.1x slower and 2.9x peak RSS on a 5 MB file.
                    validate_yaml_display_keys(&input_bytes, had_bom)?;

                    let (collected, num_docs) = evaluate_yaml_direct_filtered(
                        &input_bytes,
                        &program.expr,
                        // `doc_filter`'s `(target, global_offset)` is exactly
                        // the `--doc` arithmetic the JSON arm above does by
                        // hand.
                        args.document.map(|target| (target, global_doc_index)),
                        &mut sink,
                        DirectEvalOptions {
                            need_comments: output_config.output_format == OutputFormat::Yaml,
                            strip_style: args.pretty_print,
                            sort_keys: output_config.sort_keys,
                            mark_json_sourced: false,
                            stop_at_error: false,
                            after_bom: had_bom,
                        },
                    )?;
                    global_doc_index += num_docs;
                    // Documents that produced no results are dropped by
                    // `evaluate_yaml_direct_filtered`, so this counts
                    // documents that will actually emit -- the same measure
                    // the stdout DOM path uses for its own separators.
                    let is_multi_doc = collected.len() > 1;
                    (collected, is_multi_doc)
                };

                let mut buf_writer = BufWriter::new(&mut output_buffer);

                // `--front-matter=process`: the opening `---` is part of the text read, and the
                // closing line + body are appended after `buf_writer` is dropped, below (#6910).

                // halt/halt_error (#791): tracks real per-document output
                // only, separately from the speculative `---`/fence bytes
                // that may already be sitting in `buf_writer` above.
                let mut any_real_output = false;
                let mut split_doc_state = SplitDocState::new(has_split_doc);
                // Tracks "has any *earlier* document in this file already
                // had real output" (#1497 review) -- `doc_had_output`
                // below resets per document, deciding only where within
                // *that* document's own results the separator goes, not
                // whether this is the file's first document overall. Every
                // invocation that would reach this multi-doc separator
                // logic with `output_format == Yaml` used to take the M2
                // fast path instead (which already gets this right via its
                // own `yaml_doc_streamed` flag); `-o=auto` could never
                // satisfy that fast path's exact-format gate pre-#1493, so
                // this dormant "leading separator on the first document
                // too" bug in the DOM branch went unreachable until this
                // fix made `Auto` resolve to `Yaml` for real.
                let mut any_doc_output_this_file = false;
                // `--doc` filtering and halt-checking both happened while
                // `doc_results` was built (#1349), in whichever arm produced
                // it -- this loop only writes.
                for results in &doc_results {
                    // `output_config` was already shadowed to `use_color:
                    // false` above — reused here rather than building a
                    // second, parallel no-color config.
                    let mut doc_had_output = false;
                    for (result, comments) in results {
                        // For regular multi-doc (without split_doc), add ---
                        // before each doc's first real output — not
                        // unconditionally before the doc is even evaluated.
                        // A doc whose query yields no values gets no
                        // separator either side (#175), matching the M2 fast
                        // path's already-correct behavior above; writing it
                        // eagerly left a dangling `---` whenever a doc
                        // produced zero output, whether from an ordinary
                        // empty filter or from a halt partway through (#791).
                        let wants_doc_separator = !doc_had_output
                            && !has_split_doc
                            && output_config.output_format == OutputFormat::Yaml
                            && !output_config.no_doc
                            && is_multi_doc
                            && front_matter_body.is_none()
                            && any_doc_output_this_file;
                        // #1709 code review: deferred to `output_value`
                        // itself under `-0`, same reason as the `--eval-all`
                        // arm above -- an eager write here can't yet know
                        // whether this document's own first result will
                        // survive `output_value`'s NUL check.
                        let defer_to_nul_check = wants_doc_separator && output_config.nul_output;
                        if wants_doc_separator && !output_config.nul_output {
                            // #1701 code review: same fix as
                            // `emit_yaml_doc_separator` -- the previous
                            // document's own terminator might not have been
                            // `\n`.
                            write_doc_separator_marker(
                                &mut buf_writer,
                                terminator_from_config(&output_config),
                            )?;
                        }
                        if !defer_to_nul_check {
                            doc_had_output = true;
                            any_doc_output_this_file = true;
                        }
                        // `split_doc` (#1709 code review) takes priority
                        // over the inter-document separator above when both
                        // apply -- matches every other call site's own
                        // has_split_doc-first precedence (e.g. the
                        // --eval-all arm above).
                        let split_separator =
                            split_doc_state.write_separator(&mut buf_writer, &output_config)?;
                        any_truthy |= !matches!(result, OwnedValue::Null | OwnedValue::Bool(false));
                        let separator = split_separator.or_else(|| {
                            defer_to_nul_check.then_some(DocSeparatorArgs {
                                doc_streamed: &mut any_doc_output_this_file,
                                no_doc: output_config.no_doc,
                            })
                        });
                        output_value(&mut buf_writer, result, comments, &output_config, separator)?;
                        if defer_to_nul_check {
                            doc_had_output = true;
                        }
                        any_real_output = true;
                    }
                }
                buf_writer.flush()?;
                any_real_output
            };

            // An empty body is a front matter that nothing closes: the closing line is never empty.
            if let Some(body) = front_matter_body.as_ref().filter(|body| !body.is_empty()) {
                // #1701 code review round 4: same fix as every other `---`
                // writer -- but gated on `any_real_output`, not applied
                // unconditionally: `output_buffer` at this point holds only
                // the opening fence's own hardcoded (always-`\n`-terminated)
                // `writeln!` when no document produced real output (e.g. a
                // halt before evaluating anything), and the guard would
                // insert a spurious leading blank line there instead of
                // fixing anything -- it's only the *document content*
                // `output_value` wrote, subject to `-0`,
                // that can need it.
                if any_real_output {
                    write_doc_marker_newline_guard(
                        &mut output_buffer,
                        terminator_from_config(&output_config),
                    )?;
                }
                // The body starts with the closing line, written as the input had it (#6910).
                output_buffer.extend_from_slice(body);
            }

            // Write the output back to the file — unless a `halt`/
            // `halt_error` fired before this file produced any *real* output
            // at all. A halt aborts the whole process; this file was never
            // fully considered, so leaving its original content in place is
            // safer than truncating it to reflect an evaluation that never
            // really finished (#791) — `halt` used as an early-exit guard
            // clause is a natural way to trigger this under `-i`.
            //
            // Gated on `any_real_output`, not `output_buffer.is_empty()`:
            // the DOM branch above can pre-write a `--front-matter=process`
            // fence into `output_buffer` before evaluating the document that
            // follows it, so a halt with zero real output can still leave
            // the buffer non-empty. Checking emptiness directly would let
            // that speculative prefix defeat this guard and truncate the
            // file down to just the prefix. (The multi-doc `---` separator
            // is no longer speculative — it's written only after a document
            // has actually produced its first output, same as the M2 fast
            // path above.)
            //
            // Deliberately narrower than "output is empty": real yq (v4.53.3,
            // verified live) truncates a file to reflect a filter that
            // legitimately produces no output for it, e.g. `-i 'select(false)'`
            // or `-i 'del(.)'` both empty the file — so only a halt gets this
            // protection, not ordinary empty output. This is a deliberate,
            // tested product choice for `-i` specifically (see
            // `test_inplace_halt_before_any_output_does_not_truncate_file`
            // and its neighbors): unlike every other halt-propagation fix in
            // this codebase, "should halt-caused emptiness in one document
            // of a file still truncate the file because an earlier document
            // legitimately produced nothing" is not dictated by any jq
            // semantics `halt`/`halt_error` must uphold — mikefarah/yq (the
            // real-yq oracle used elsewhere in this codebase) does not even
            // parse `halt`/`if`/`then`/`end` the same way, so there is no
            // external contract to defer to here, only this project's own
            // considered choice to err toward preserving user data whenever
            // a halt is involved.
            // #1615 adds the `report_count` term; see `reports_before_file`.
            if (any_real_output || sink.halted().is_none())
                && sink.report_count() == reports_before_file
            {
                std::fs::write(path, &output_buffer)
                    .with_context(|| format!("failed to write to file: {}", path.display()))?;
            }

            // halt/halt_error (#791) outranks editing any further files.
            if sink.halted().is_some() {
                break 'inplace_files;
            }
            // `--on-error=stop` (#5507): the file whose program raised is left untouched above,
            // and no later file is edited. Without the flag `--inplace` carries on (#1615); a
            // decode failure or a resource cap does not stop it either, as on every other route.
            if args.on_error == Some(OnError::Stop)
                && sink.ends_run_since(program_errors_before_file)
            {
                break 'inplace_files;
            }
        }
    } else {
        // Standard path: evaluate inputs. Both YAML and JSON input go
        // through `evaluate_yaml_direct_filtered`'s cursor-native evaluator
        // (#1398) -- see its own doc comment for why.

        // Collect input sources with their bytes and formats. `--front-matter`
        // is applied before validation, since the raw file bytes (e.g.
        // Markdown) aren't valid standalone YAML; `process` mode's body is
        // carried alongside each source for reattachment in the output loop
        // below.
        let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
            Some(gathered) => gathered,
            None => gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
            )?,
        };
        // #1564: each file's results are collected/emitted independently
        // of the others (the two loops below) -- process whatever passed
        // and report the failure once done, instead of losing every
        // earlier file's already-valid output the way this path used to.
        deferred_validate_exit_code = validate_exit_code;

        // Process all inputs first to collect results, then determine multi-doc status
        // This avoids double-parsing YAML for document counting
        // Each entry in all_results is a Vec of document results from one file.
        // Each result carries its parallel CommentTree (issue #710); JSON
        // input has none, so it's paired with CommentTree::empty()
        // internally by `evaluate_yaml_direct_filtered`'s `need_comments`
        // gate below.
        let mut all_results: Vec<Vec<Vec<ResultWithComments>>> = Vec::new();
        let mut global_doc_index: usize = 0;
        'collect: for (bytes, format, _, after_bom, file_index) in &input_sources {
            // #2427: `file_index` is a per-file constant on this path -- each
            // file is evaluated independently, so there is no combined
            // array whose top-level index could stand in for it. Real yq
            // stamps the number on every node as it decodes the file
            // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
            // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
            // on both binaries because of it.
            let _file_index_scope = file_index_scope_for(*file_index);

            // Yaml/Auto and Json both go through the same cursor-native
            // evaluator now (#1398) -- see the matching comment on the
            // `--split-exp` loop above for why (JSON is a YAML subset;
            // routing it through `YamlIndex`/`mark_json_sourced` keeps
            // duplicate-key handling format-independent, unlike the old
            // `parse_input`/`evaluate_input` eager-`OwnedValue` path).
            let doc_filter = args.document.map(|target| (target, global_doc_index));
            // JSON output never reads `CommentTree` (see
            // `output_value`'s JSON branch), so don't build one (#710) --
            // resolved per-source, not the invocation-wide default (#1493:
            // `Auto` must match this source's own format).
            let need_comments =
                resolve_output_format(output_config.output_format, *format) == OutputFormat::Yaml;
            let (doc_results, num_docs) = evaluate_yaml_direct_filtered(
                bytes,
                &program.expr,
                doc_filter,
                &mut sink,
                DirectEvalOptions {
                    need_comments,
                    strip_style: args.pretty_print,
                    sort_keys: output_config.sort_keys,
                    mark_json_sourced: *format == InputFormat::Json,
                    stop_at_error: true,
                    after_bom: *after_bom,
                },
            )?;
            global_doc_index += num_docs;
            all_results.push(doc_results);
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
        // arm above) or -- for `-o=auto` specifically, pre-#1493 -- never
        // satisfied the `Yaml` check here at all).
        // For --front-matter=process: each file's own leading/closing ---
        // fences wrap its transformed front matter, followed by its
        // untouched body (carried alongside `input_sources`, gathered above).
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        let mut any_yaml_doc_output = false;
        for (file_idx, doc_results) in all_results.into_iter().enumerate() {
            let front_matter_body = input_sources
                .get(file_idx)
                .and_then(|(_, _, body, ..)| body.as_ref());
            // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
            // #1493's `Auto` resolution) -- both need this specific
            // source's own `InputFormat`, not the invocation-wide default,
            // since `--input-format auto` can mix JSON and YAML sources in
            // one invocation.
            let source_format = input_sources
                .get(file_idx)
                .map_or(InputFormat::Yaml, |(_, format, ..)| *format);
            let file_output_config = output_config.for_source(
                &args,
                output_basis_format(&args, &input_files, source_format),
            );

            // Tracks "did this file's own document loop write any real
            // output" (#1701 code review round 4), separately from
            // `any_yaml_doc_output` above (invocation-wide, drives the
            // *inter-document* `---` decision, not this file's closing
            // front-matter fence) -- mirrors the `--inplace` path's own
            // `any_real_output`.
            let mut any_output_this_file = false;
            for results in doc_results {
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
                let wants_doc_separator = !has_split_doc
                    && file_output_config.output_format == OutputFormat::Yaml
                    && !output_config.no_doc
                    && is_multi_doc
                    && front_matter_body.is_none()
                    && any_yaml_doc_output;
                // #1709 code review: deferred to `output_value` itself
                // under `-0`, same reason as the `--eval-all`/`--inplace`
                // arms above -- an eager write here can't yet know whether
                // this document's own first result will survive
                // `output_value`'s NUL check.
                let defer_to_nul_check = wants_doc_separator && file_output_config.nul_output;
                if wants_doc_separator && !file_output_config.nul_output {
                    // #1701 code review: same fix as
                    // `emit_yaml_doc_separator` -- the previous document's
                    // own terminator might not have been `\n`.
                    write_doc_separator_marker(
                        &mut writer,
                        terminator_from_config(&file_output_config),
                    )?;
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
                for (result, mut comments) in results {
                    // A later file's `---` preamble marker is the separator written above
                    // (#4086): yq prints it once.
                    if wants_doc_separator && !defer_to_nul_check {
                        if let Some(rest) = comments
                            .meta()
                            .preamble()
                            .and_then(|pre| pre.strip_prefix("---\n"))
                        {
                            let rest = (!rest.is_empty()).then(|| rest.to_string());
                            *comments.meta_mut() = comments.meta().with_preamble(rest);
                        }
                    }
                    // `split_doc` (#1709 code review) takes priority over
                    // the inter-document separator above when both apply --
                    // matches every other call site's own has_split_doc-
                    // first precedence.
                    let split_separator =
                        split_doc_state.write_separator(&mut writer, &file_output_config)?;
                    any_truthy |= !matches!(&result, OwnedValue::Null | OwnedValue::Bool(false));
                    let separator = split_separator.or_else(|| {
                        (defer_to_nul_check && first_result_in_doc).then_some(DocSeparatorArgs {
                            doc_streamed: &mut any_yaml_doc_output,
                            no_doc: output_config.no_doc,
                        })
                    });
                    output_value(
                        &mut writer,
                        &result,
                        &comments,
                        &file_output_config,
                        separator,
                    )?;
                    first_result_in_doc = false;
                    any_output_this_file = true;
                }
            }
            if let Some(body) = front_matter_body.filter(|body| !body.is_empty()) {
                let line_ending = front_matter::body_line_ending(body);
                // #1701 code review round 4: same fix as the `--inplace`
                // path's closing fence -- gated on whether this file's
                // document loop actually wrote anything (subject to
                // `-0`), not applied unconditionally: with
                // zero real output, `writer` at this point holds only the
                // opening fence's own always-`\n`-terminated `writeln!`.
                if any_output_this_file {
                    write_doc_marker_newline_guard(
                        &mut writer,
                        terminator_from_config(&file_output_config),
                    )?;
                }
                // The body starts with the closing line, written as the input had it (#6910).
                writer.write_all(body)?;
                // A body with no trailing line break would otherwise run
                // straight into the next file's opening fence (or whatever
                // follows), corrupting the stream -- ensure one separates
                // them, matching this body's own line-ending convention. The
                // last file's own text is left as it was, as yq leaves it
                // (#6910).
                if file_idx + 1 < input_sources.len() && !body.ends_with(b"\n") {
                    writer.write_all(line_ending)?;
                }
            }
        }
    }

    writer.flush()?;

    // halt/halt_error (#791) outranks everything below — every branch above
    // stops evaluating further input as soon as it's requested, but still
    // finishes writing whatever output it already had buffered/collected.
    if let Some(code) = sink.halted() {
        return Ok(code);
    }

    // #1564: a `--validate` failure on a later file, discovered up front
    // during gathering, outranks the normal success/hit/falsy
    // determination below -- but every earlier file that DID pass
    // validation was still processed/emitted above (see
    // `deferred_validate_exit_code`'s own comment). A halt during that
    // processing still wins, same precedence the M2-streaming path
    // already gives it (checked immediately above).
    if let Some(code) = deferred_validate_exit_code {
        return Ok(code);
    }

    Ok(run_exit_code(&sink, args.exit_status, any_truthy))
}

/// The exit code of a run that was not halted. An uncaught error outranks -e: the filter failed,
/// which is not the same as it succeeding with a falsy result (#355 vs #178). yq collapses both
/// to 1, but the diagnostic already went to stderr, so reporting "no matches found" on top of it
/// would be misleading.
fn run_exit_code(sink: &ErrorSink, exit_status: bool, any_truthy: bool) -> i32 {
    if sink.hit() {
        return DiagStyle::Yq.error_exit_code();
    }

    // #6923: under an `-o=<format>` encoder every result is text, so `-e` reads the value the
    // encoder was handed instead.
    let any_truthy = jq::output_encoder_saw_truthy().unwrap_or(any_truthy);

    // yq compat: empty output and all-falsy output are the same failure,
    // reported on stderr with a fixed message and exit 1.
    if exit_status && !any_truthy {
        eprintln!("Error: no matches found");
        return exit_codes::FALSE_OR_NULL;
    }

    exit_codes::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #7028: yq's test for "the name already has an extension" is `\.[a-zA-Z0-9]+$`, not
    /// `Path::extension`; the rows are the shapes that tell the two apart, captured from yq v4.53.3.
    #[test]
    fn test_split_exp_name_extension_is_a_dot_then_ascii_letters_or_digits_at_the_end_7028() {
        for kept in [
            "x.txt", "x.yml", "x.YML", "x.1", "x.A1b2", "x.tar.gz", "x..yml", "a/b.c", ".h1",
        ] {
            assert!(split_exp_name_has_extension(kept), "{kept}");
        }
        for appended in [
            "", ".", "x", "x1", "0", "x.", "x.txt.", "x.a-b", "x.a_b", "x.a b", "x.\u{e9}", "x.$",
            "x/.a-b", "\u{e9}",
        ] {
            assert!(!split_exp_name_has_extension(appended), "{appended:?}");
        }
    }

    /// #7029: the directory a `--split-exp` file is made in is Go's `filepath.Dir` of the name: its last
    /// element dropped and the rest cleaned lexically (`.` and `x/..` folded, `..` above the root
    /// dropped, a leading `..` kept), `.` when nothing is left.
    #[cfg(unix)]
    #[test]
    fn test_split_exp_directory_is_the_lexically_cleaned_parent_7029() {
        for (name, want) in [
            ("x.yml", "."),
            ("./x.yml", "."),
            ("d/x.yml", "d"),
            ("a//b/x.yml", "a/b"),
            ("a/./b/x.yml", "a/b"),
            ("a/b/../c/x.yml", "a/c"),
            ("a/../x.yml", "."),
            ("d/../x.yml", "."),
            ("../x.yml", ".."),
            ("../../out/x.yml", "../../out"),
            ("a/../../x.yml", ".."),
            ("/x.yml", "/"),
            ("/a/x.yml", "/a"),
            ("/../x.yml", "/"),
            ("/a/../../x.yml", "/"),
            ("d/.yml", "d"),
            ("d/x/.yml", "d/x"),
        ] {
            assert_eq!(
                split_exp_directory(name),
                std::path::PathBuf::from(want),
                "{name}"
            );
        }
    }

    /// #7028: the extension follows the resolved output format, `json` and `properties` for those two
    /// encoders and `yml` for every other.
    #[test]
    fn test_split_exp_file_name_appends_the_formats_extension_7028() {
        use OutputFormat::*;
        for (format, want) in [
            (Yaml, "x1.yml"),
            (Json, "x1.json"),
            (Props, "x1.properties"),
            (Auto, "x1.yml"),
            (Shell, "x1.yml"),
            (Csv, "x1.yml"),
            (Tsv, "x1.yml"),
            (Lua, "x1.yml"),
            (Xml, "x1.yml"),
            (Kyaml, "x1.yml"),
            (Toml, "x1.yml"),
            (Ini, "x1.yml"),
            (Base64, "x1.yml"),
            (Uri, "x1.yml"),
        ] {
            assert_eq!(split_exp_file_name("x1", format), want, "{format:?}");
        }
        assert_eq!(split_exp_file_name("x1.txt", Json), "x1.txt");
        assert_eq!(split_exp_file_name("x1.", Json), "x1..json");
        assert_eq!(split_exp_file_name("", Yaml), ".yml");
    }

    /// #6335: the writer numbers a repeated key's earlier entries by position among that key's
    /// shadows (also under a sort, which is stable), numbers nothing when the tree kept no
    /// spelling, and refuses to number a key whose kept leaves are a different count from the
    /// shadows the mapping holds, since position would then attach another entry's spelling.
    #[test]
    fn test_object_entries_number_a_keys_shadows_by_position_6335() {
        let mut obj = ObjectMap::default();
        for (key, value) in [
            ("a", OwnedValue::Null),
            ("b", OwnedValue::Int(1)),
            ("a", OwnedValue::Null),
            ("a", OwnedValue::Int(2)),
        ] {
            obj.push_occurrence(key.to_string(), value);
        }
        let leaves = |count: usize| {
            let spelled = CommentTree::leaf(NodeMeta::empty().with_spelling(Some(String::new())));
            IndexMap::from([("a".to_string(), vec![spelled; count])])
        };
        let tree_with = |count: usize| {
            let mut keys = IndexMap::new();
            succinctly::jq::eval_generic::KeyMeta::record_shadows(&mut keys, leaves(count));
            CommentTree::object(NodeMeta::empty(), IndexMap::new(), keys)
        };
        let numbered = |tree: &CommentTree, sort_keys: bool| -> Vec<(String, bool, usize)> {
            ObjectEntries::of(&obj, tree, sort_keys)
                .map(|(k, _, live, ordinal)| (k.clone(), live, ordinal))
                .collect()
        };
        let entry = |k: &str, live: bool, ordinal: usize| (k.to_string(), live, ordinal);

        // Two shadows of `a`, two leaves kept: the n-th shadow is the n-th leaf.
        assert_eq!(
            numbered(&tree_with(2), false),
            [
                entry("a", false, 0),
                entry("b", true, 0),
                entry("a", false, 1),
                entry("a", true, 0),
            ]
        );
        assert_eq!(
            numbered(&tree_with(2), true),
            [
                entry("a", false, 0),
                entry("a", false, 1),
                entry("a", true, 0),
                entry("b", true, 0),
            ]
        );
        // One leaf kept for two shadows: not aligned, so neither is numbered.
        assert_eq!(
            numbered(&tree_with(1), false)
                .iter()
                .map(|(_, _, ordinal)| *ordinal)
                .collect::<Vec<_>>(),
            [usize::MAX, 0, usize::MAX, 0]
        );
        // A tree that kept no spelling has nothing to find, so nothing is numbered.
        assert!(numbered(&CommentTree::empty(), false)
            .iter()
            .all(|(_, _, ordinal)| *ordinal == 0));
        // A misaligned or absent leaf is the empty tree, never another entry's.
        assert!(tree_with(1)
            .shadow_field("a", usize::MAX)
            .meta()
            .spelling()
            .is_none());
    }

    /// #2004: `stream_maybe_colored` writes the colorized results before the first NUL and
    /// stops, which is only sound if that is the same text as the corresponding leading slice
    /// of the whole colored render. The colorizer resets its lexer state at every result
    /// boundary, so it is -- including for results that open a span another result closes.
    #[test]
    fn test_colorize_yaml_prefix_at_a_boundary_is_a_prefix_of_the_whole_2004() {
        // Each case is the results, in order; the buffer is their concatenation (no terminator
        // byte between them) and a boundary is recorded where each one ends.
        for results in [
            vec!["hello", "\"world\"", "x"],
            vec!["a: 1\n", "b: 2\n", "- foo\n", "bar: 1\n"],
            vec!["- foo\n", "bar: 1"],
            vec!["\"quoted \\\" escape\": v\n", "k: 'it''s'\n"],
        ] {
            let buf = results.concat();
            let boundaries: Vec<usize> = results
                .iter()
                .scan(0, |end, r| {
                    *end += r.len();
                    Some(*end)
                })
                .collect();
            for terminator in [Terminator::Nul, Terminator::Newline, Terminator::None] {
                let whole = colorize_yaml_in_pieces(&buf, terminator, &boundaries, &[]);
                for k in 1..=boundaries.len() {
                    let prefix = colorize_yaml_in_pieces(
                        &buf[..boundaries[k - 1]],
                        terminator,
                        &boundaries[..k],
                        &[],
                    );
                    assert!(
                        whole.starts_with(&prefix),
                        "{results:?} {terminator:?} k={k}\nprefix: {prefix:?}\nwhole:  {whole:?}"
                    );
                }
            }
        }
    }

    /// #5357: a text holds no content when it is blank lines, `#` comment lines and at most one
    /// `---` line; anything else (content, a second marker, a directive, a `...`, a tab, a `\r`) keeps
    /// the route it had.
    #[test]
    fn test_holds_no_content_5357() {
        for yes in [
            "\n",
            "\n\n",
            "  \n",
            "---",
            "---\n",
            "--- \n",
            "\n---\n\n",
            "# c",
            "# c\n",
            "  # c\n",
            "# c\n\n---\n# d\n",
        ] {
            assert!(holds_no_content(yes.as_bytes()), "{yes:?}");
        }
        for no in [
            "a: 1\n",
            "---\n---\n",
            "--- 5\n",
            "---\na: 1\n",
            "...\n",
            "%YAML 1.2\n---\n",
            "\t\n",
            "\r\n",
            "# c\n\r\n",
            "  ---\n",
            "----\n",
            "- x\n",
        ] {
            assert!(!holds_no_content(no.as_bytes()), "{no:?}");
        }
    }

    /// #5357: only a BOM-prefixed source with no content is rewritten, to the line break the header
    /// route prints as a blank line, and then it is no longer read as a mark-led source.
    #[test]
    fn test_settle_bom_source_5357() {
        assert_eq!(
            settle_bom_source(b"---\n".to_vec(), true),
            (b"\n".to_vec(), false)
        );
        assert_eq!(
            settle_bom_source(b"# c\n".to_vec(), true),
            (b"\n".to_vec(), false)
        );
        // Content keeps its bytes and its mark.
        assert_eq!(
            settle_bom_source(b"a: 1\n".to_vec(), true),
            (b"a: 1\n".to_vec(), true)
        );
        // No mark: nothing changes, whatever the text.
        assert_eq!(
            settle_bom_source(b"---\n".to_vec(), false),
            (b"---\n".to_vec(), false)
        );
        // Nothing at all is not rewritten (the synthesized empty document is the reader's).
        assert_eq!(settle_bom_source(Vec::new(), true), (Vec::new(), true));
    }

    /// #8127: the texts yq's YAML decoder reads no document from when no header is set aside, and
    /// the ones it reads one from or fails on (captured from yq v4.53.3 as a later `ea` file).
    #[test]
    fn test_yaml_reads_no_document_8127() {
        for none in [
            "",
            "\n\n",
            "   ",
            "\r\n\r\n",
            "#",
            "# c",
            "  # c\n\n# d\n",
            "#a\r#b\r",
            "# c\t\n",
            "# c\n\t# d\n",
            "# c\n \t\n# d",
            "\u{85}",
            "# c\u{2028}  \n# d",
            "# \u{7f}\u{90}\u{feff}\u{1f600}\n",
        ] {
            assert!(yaml_reads_no_document(none.as_bytes()), "{none:?}");
        }
        for other in [
            "---\n",
            "# c\n---\n",
            "~\n",
            "null",
            "...\n",
            "%YAML 1.1\n",
            "a: 1\n",
            "\u{a0}# c\n",
            "# c\u{2028}b: 1\n",
            "\t\n",
            "\t# c\n",
            "\n\t# c\n",
            "# c\n\t\n",
            "# c\n\t\n \n",
            "# c\u{2029}\t# d",
            "# \u{1}\n",
            "# c\n\u{c}\n",
            "# \u{ffff}\n",
        ] {
            assert!(!yaml_reads_no_document(other.as_bytes()), "{other:?}");
        }
        assert!(!yaml_reads_no_document(b"# \xff\n"));
        // A second byte-order mark, the reader having dropped the first.
        for none in ["\u{feff}", "\u{feff}# c\n", "\u{feff}  # c", "\u{feff}\n\n"] {
            assert!(yaml_reads_no_document(none.as_bytes()), "{none:?}");
        }
        for other in [
            "\u{feff}\n# c\n",
            "\u{feff}# c\u{2028}",
            "\u{feff}\u{feff}",
            "\u{feff}a: 1\n",
        ] {
            assert!(!yaml_reads_no_document(other.as_bytes()), "{other:?}");
        }
    }

    /// #5357: the reader reports a dropped mark for YAML that still holds a document, and only then.
    #[test]
    fn test_the_reader_reports_a_dropped_bom_5357() {
        let read = |bytes: &[u8], format: InputFormat, front_matter: bool| {
            empty_input_reads_as(bytes.to_vec(), format, &[], 0, front_matter, true)
                .map(|(bytes, _format, synthesized, had_bom)| (bytes, synthesized, had_bom))
        };
        let bom = "\u{feff}---\na: 1\n".as_bytes();
        assert_eq!(
            read(bom, InputFormat::Yaml, false),
            Some((b"---\na: 1\n".to_vec(), false, true))
        );
        // No mark, no flag.
        assert_eq!(
            read(b"---\na: 1\n", InputFormat::Yaml, false),
            Some((b"---\na: 1\n".to_vec(), false, false))
        );
        // JSON keeps its mark (yq refuses it), and `--front-matter` keeps the header model.
        assert_eq!(
            read(bom, InputFormat::Json, false).map(|r| r.2),
            Some(false)
        );
        assert_eq!(read(bom, InputFormat::Yaml, true).map(|r| r.2), Some(false));
        // A file of only the mark is the synthesized empty document, which has no mark to report.
        assert_eq!(
            read("\u{feff}".as_bytes(), InputFormat::Yaml, false),
            Some((b"\n".to_vec(), true, false))
        );
    }

    /// Colors `yaml` through [`YamlColorizer`] in pieces: a piece ends at every one of `cuts`
    /// and every one of `boundaries`, and a result ends at each of the latter.
    fn colorize_yaml_in_pieces(
        yaml: &str,
        terminator: Terminator,
        boundaries: &[usize],
        cuts: &[usize],
    ) -> String {
        let mut events: Vec<(usize, bool)> = boundaries.iter().map(|&b| (b, true)).collect();
        events.extend(cuts.iter().map(|&c| (c, false)));
        events.sort_unstable();
        let mut colorizer = YamlColorizer::default();
        let mut result = String::new();
        let mut start = 0;
        for (pos, ends_result) in events {
            colorizer.push_str(&yaml[start..pos], &mut result);
            start = pos;
            if ends_result {
                colorizer.boundary(terminator, &mut result);
            }
        }
        colorizer.push_str(&yaml[start..], &mut result);
        colorizer.finish(&mut result);
        result
    }

    /// #808: a streamed render reaches the colorizer in whatever pieces the streamers write, so
    /// coloring it piecewise must give the bytes coloring it whole does. The cases a piece can
    /// end inside: a list marker's lookahead (held until its line or result answers it), a
    /// nested marker, a quoted scalar and an escape.
    #[test]
    fn test_yaml_colorizer_output_is_independent_of_chunking_808() {
        for (yaml, boundaries) in [
            ("- a: 1\n  b: 2\n- - x: 'it''s'\n  - 3\n", &[][..]),
            ("- foobar: 1", &[5][..]),
            ("- foo\nbar: 1\n", &[6, 13][..]),
            ("key: \"a\\\"b\"\n- \"q: x\"\n- k\\: v\n- ", &[][..]),
            ("\"k\": v\n-", &[7][..]),
            ("é: ü\n- ö", &[][..]),
        ] {
            for terminator in [Terminator::Nul, Terminator::Newline, Terminator::None] {
                let whole = colorize_yaml_in_pieces(yaml, terminator, boundaries, &[]);
                let char_ends: Vec<usize> = yaml.char_indices().map(|(i, _)| i).skip(1).collect();
                assert_eq!(
                    colorize_yaml_in_pieces(yaml, terminator, boundaries, &char_ends),
                    whole,
                    "{yaml:?} one character at a time"
                );
                for &cut in &char_ends {
                    assert_eq!(
                        colorize_yaml_in_pieces(yaml, terminator, boundaries, &[cut]),
                        whole,
                        "{yaml:?} cut at {cut}"
                    );
                }
            }
        }
    }

    /// #808, #5416: a streamed `-C` holds a line and the line after it, not the output: the
    /// first line of a long render has reached `out` long before the render ends.
    #[test]
    fn test_yaml_colorizer_holds_lines_not_the_output_808() {
        let mut colorizer = YamlColorizer::default();
        let mut out = String::new();
        let line = "key: value\n";
        for _ in 0..50 {
            colorizer.push_str(line, &mut out);
        }
        let colored_so_far = out.len();
        assert!(
            colored_so_far > 40 * line.len(),
            "only {colored_so_far} bytes written after 50 lines"
        );
        for _ in 0..50 {
            colorizer.push_str(line, &mut out);
        }
        assert!(out.len() > colored_so_far);
    }

    /// #5416: a quoted scalar is not started until its closing quote has arrived, wherever the
    /// pieces fall, and one that never closes still prints once the result ends.
    #[test]
    fn test_yaml_colorizer_waits_for_a_quoted_scalars_close_5416() {
        let whole = "a: \"x\ny\"\nb: 'it''s'\n";
        let expected = colorize_yaml(whole);
        for cut in 1..whole.len() {
            let mut colorizer = YamlColorizer::default();
            let mut out = String::new();
            colorizer.push_str(&whole[..cut], &mut out);
            colorizer.push_str(&whole[cut..], &mut out);
            colorizer.finish(&mut out);
            assert_eq!(out, expected, "cut at {cut}");
        }
        let colored = colorize_yaml("a: \"never closed\n");
        assert!(colored.contains("never closed"), "{colored:?}");
    }

    /// A `Write` that shares what it was handed, so a test can read it while the writer is
    /// still borrowed by a render.
    struct SharedWriter(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// #808: `--colors` writes a render as it is colored, a buffer's worth at a time, not after
    /// the render returns -- what gives `-C` constant memory and lets `| head` stop it early --
    /// and the bytes are the whole-output colorizer's.
    #[test]
    fn test_colored_render_reaches_the_writer_before_it_returns_808() {
        use core::fmt::Write as _;
        let yaml = "a: 1\n".repeat(COLOR_BLOCK_BYTES);
        let json = format!("[{}", "1,".repeat(COLOR_BLOCK_BYTES));
        for (syntax, first, rest, expected) in [
            (
                ColorSyntax::Yaml,
                yaml.as_str(),
                "b: x\n",
                colorize_yaml(&format!("{yaml}b: x\n")),
            ),
            (
                ColorSyntax::Json,
                json.as_str(),
                "2]",
                output::colorize_json_per_token(&format!("{json}2]"), &ColorScheme::default()),
            ),
        ] {
            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let mut writer = SharedWriter(seen.clone());
            let rendered = stream_maybe_colored(
                &mut writer,
                true,
                Terminator::Newline,
                None,
                syntax,
                |out| {
                    // A token at a time, as the streamers write (ASCII, so every cut is a
                    // character boundary).
                    for piece in first.as_bytes().chunks(3) {
                        out.write_str(core::str::from_utf8(piece).unwrap())?;
                    }
                    let written_mid_render = seen.borrow().len();
                    out.write_str(rest)?;
                    Ok(written_mid_render)
                },
            )
            .unwrap()
            .unwrap();
            assert!(
                rendered > 0,
                "{syntax:?}: nothing written before the render returned"
            );
            writer.flush().unwrap();
            assert_eq!(String::from_utf8(seen.take()).unwrap(), expected);
        }
    }

    /// A `Write` whose every write fails, for the paths that report a dead output.
    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("closed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// #808: a write larger than a block is cut into blocks without splitting a character, a
    /// result's end drains a block's worth of color, and a finish with nothing left writes
    /// nothing.
    #[test]
    fn test_colorizer_block_edges_808() {
        // The block boundary (byte 8192) falls inside the two-byte `é`.
        let json = format!(
            "[\"{}é{}\"]",
            "a".repeat(COLOR_BLOCK_BYTES - 3),
            "b".repeat(10)
        );
        assert!(!json.is_char_boundary(COLOR_BLOCK_BYTES));
        let mut colorizer = Colorizer::new(ColorSyntax::Json);
        let mut out = Vec::new();
        colorizer.write(&mut out, &json).unwrap();
        colorizer.finish(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            output::colorize_json_per_token(&json, &ColorScheme::default())
        );

        // Under a block of text, over one once colored: the result's end writes it.
        let yaml = "a: 1\n".repeat(COLOR_BLOCK_BYTES / 5 - 10);
        assert!(yaml.len() < COLOR_BLOCK_BYTES);
        let mut colorizer = Colorizer::new(ColorSyntax::Yaml);
        let mut out = Vec::new();
        colorizer.write(&mut out, &yaml).unwrap();
        assert_eq!(out, Vec::<u8>::new());
        colorizer.end_result(&mut out, Terminator::Newline).unwrap();
        assert!(!out.is_empty(), "the colored block was not written");
        colorizer.finish(&mut out).unwrap();
        let mut expected = String::new();
        let mut lexer = YamlColorizer::default();
        lexer.push_str(&yaml, &mut expected);
        lexer.boundary(Terminator::Newline, &mut expected);
        lexer.finish(&mut expected);
        assert_eq!(String::from_utf8(out).unwrap(), expected);

        let mut out = Vec::new();
        Colorizer::new(ColorSyntax::Json).finish(&mut out).unwrap();
        assert_eq!(out, Vec::<u8>::new());
    }

    /// #808: a dead output is reported as a write error, whether the render fills a block
    /// (the write fails mid-render) or ends short of one (the write fails closing the last span).
    #[test]
    fn test_colored_render_to_a_failing_writer_808() {
        use core::fmt::Write as _;
        for terminator in [Terminator::Newline, Terminator::Nul] {
            for body in [
                "[1]".to_string(),
                format!("[{}1]", "1,".repeat(COLOR_BLOCK_BYTES)),
            ] {
                let err = stream_maybe_colored(
                    &mut FailingWriter,
                    true,
                    terminator,
                    None,
                    ColorSyntax::Json,
                    |out| out.write_str(&body).map_err(StreamFailure::from),
                )
                .unwrap_err();
                assert_eq!(err.to_string(), "Write error", "{terminator:?}");
            }
        }
        // `-0` with a document separator checks each result before coloring it, so the
        // short render's colored text is only written when the render finishes.
        let mut doc_streamed = false;
        let err = stream_maybe_colored(
            &mut FailingWriter,
            true,
            Terminator::Nul,
            Some(DocSeparatorArgs {
                doc_streamed: &mut doc_streamed,
                no_doc: true,
            }),
            ColorSyntax::Yaml,
            |out| out.write_str("a: 1\n").map_err(StreamFailure::from),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "Write error");
    }

    /// #2706: a write followed by a *static* navigation is split into the write and the steps
    /// the tail walks; every other shape keeps the route it had.
    #[test]
    fn test_split_trailing_static_nav_2706() {
        let split = |filter: &str| {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            split_trailing_static_nav(&expr).map(|(prefix, _nav, steps)| {
                let steps: Vec<String> = steps
                    .iter()
                    .map(|s| match s {
                        TreeStep::Key(k) => (*k).to_string(),
                        TreeStep::Index(i) => format!("[{i}]"),
                    })
                    .collect();
                (is_alias_sensitive_assign(&prefix), steps.join("/"))
            })
        };
        for (filter, steps) in [
            (".a.b = \"y\" | .a", "a"),
            (".a.b = \"y\" | .a.e", "a/e"),
            (".a.b |= \"y\" | .a.e[1]", "a/e/[1]"),
            ("del(.a.b) | .a?", "a"),
            (".a = 1 | .b = 2 | .a.c", "a/c"),
            ("(.a.b = \"y\" | .a)", "a"),
        ] {
            assert_eq!(split(filter), Some((true, steps.to_string())), "{filter}");
        }
        for filter in [
            // No navigation tail, so nothing to split off.
            ".a.b = \"y\"",
            ".a.b = \"y\" | .",
            // No write in front of the tail: a plain read, already answered by the cursor.
            ".a.b",
            ".a | .b",
            // A tail the static walk cannot follow.
            ".a.b = \"y\" | .a[]",
            ".a.b = \"y\" | .a[-1]",
            ".a.b = \"y\" | .[(.i)]",
            // Navigation in the middle of the pipe stays on today's route.
            ".a.b = \"y\" | .a | .f = 2",
            // A prefix that is not a presentation-preserving write.
            ".a.b = \"y\" | map(.) | .a",
            "[.a.b = \"y\"] | .[0]",
        ] {
            assert_eq!(split(filter), None, "{filter}");
        }
    }

    /// #2806: a key's comment can hold two lines (a floated comment, then its own); the first
    /// goes after the key and the rest on lines of their own at the key's indent, with go-yaml's
    /// blank line before them at the top level only.
    #[test]
    fn test_comment_suffix_text_continues_on_the_keys_indent_2806() {
        assert_eq!(comment_suffix_text("# one", "  "), " # one");
        assert_eq!(comment_suffix_text("# one\n# two", "  "), " # one\n  # two");
        assert_eq!(comment_suffix_text("# one\n# two", ""), " # one\n\n# two");
        assert_eq!(
            comment_suffix_text("# one\n\n# three", "    "),
            " # one\n\n    # three"
        );
    }

    /// `Builtin::FirstStream`/`LastStream` (the "Phase 13" builtin-table
    /// spelling of `first(expr)`/`last(expr)`, distinct from the
    /// `Expr::FirstExpr`/`LastExpr` the parser actually produces --
    /// `parse_first_expr`/`parse_last_expr` are checked earlier in the
    /// primary-expression dispatch, so `try_parse_builtin`'s construction of
    /// these variants is unreachable from CLI input today) still needs the
    /// same #997 recursion as its `Expr::FirstExpr`/`LastExpr` sibling, since
    /// both arms share the exact risk this PR closes -- exercised directly
    /// here since no filter string can reach it through the parser.
    #[test]
    fn test_can_use_m2_streaming_recurses_into_builtin_first_last_stream_997() {
        let navigation = Expr::Builtin(Builtin::FirstStream(Box::new(Expr::Iterate)));
        assert!(can_use_m2_streaming(&navigation));

        let arithmetic = Expr::Builtin(Builtin::LastStream(Box::new(Expr::Arithmetic {
            op: succinctly::jq::ArithOp::Add,
            left: Box::new(Expr::Identity),
            right: Box::new(Expr::Literal(succinctly::jq::Literal::Float(1e100))),
            settle: succinctly::jq::ArithSettleMemo::default(),
        })));
        assert!(!can_use_m2_streaming(&arithmetic));
    }

    /// #757: `map(f)` recurses into `f` for the same reason
    /// `FirstExpr`/`LastExpr` do above -- a navigational body streams every
    /// element from its own cursor, while a computing one materializes an
    /// `OwnedValue::Float` that only the DOM path formats correctly (#997,
    /// #949, #1090). Pinned here so a later "just return `true`" simplification
    /// has to argue with a test rather than silently route arithmetic at the
    /// M2 streamers.
    #[test]
    fn test_can_use_m2_streaming_recurses_into_map_body_757() {
        for navigational in [
            Expr::Identity,
            Expr::Field("name".to_string()),
            Expr::Builtin(Builtin::Select(Box::new(Expr::Identity))),
        ] {
            let map = Expr::Builtin(Builtin::Map(Box::new(navigational)));
            assert!(can_use_m2_streaming(&map), "{map:?} should stream");
        }

        let computing = Expr::Builtin(Builtin::Map(Box::new(Expr::Arithmetic {
            op: succinctly::jq::ArithOp::Add,
            left: Box::new(Expr::Identity),
            right: Box::new(Expr::Literal(succinctly::jq::Literal::Float(1e100))),
            settle: succinctly::jq::ArithSettleMemo::default(),
        })));
        assert!(!can_use_m2_streaming(&computing));

        // The `Pipe` arm already requires every stage to qualify, so a
        // rejected `map` body disqualifies the whole chain it sits in.
        let piped = Expr::Pipe(vec![Expr::Field("r".to_string()), computing].into());
        assert!(!can_use_m2_streaming(&piped));
    }

    #[test]
    fn test_yaml_to_owned_value_string() {
        let yaml = b"name: Alice";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Root is a document array, get first doc
        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    assert_eq!(
                        map.get("name"),
                        Some(&OwnedValue::String("Alice".to_string().into()))
                    );
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_number() {
        let yaml = b"age: 30";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    assert_eq!(map.get("age"), Some(&OwnedValue::Int(30)));
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_emit_yaml_value_number_literal_nan_and_infinite() {
        // A `NumberLiteral` that parses to a non-finite float (NaN or +/-
        // infinity -- reachable from a document number that overflows f64,
        // e.g. `1e400`) must render the same YAML sentinels as a plain
        // non-finite Float, not fall through to `number_str`.
        let config = OutputConfig {
            output_format: OutputFormat::Yaml,
            compact: true,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: String::new(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
        };

        let nan = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into());
        assert_eq!(
            emit_yaml_value(&nan, &CommentTree::empty(), &config, "", false),
            ".nan"
        );

        let pos_inf = OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e400".into());
        assert_eq!(
            emit_yaml_value(&pos_inf, &CommentTree::empty(), &config, "", false),
            ".inf"
        );

        let neg_inf =
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-1e400".into());
        assert_eq!(
            emit_yaml_value(&neg_inf, &CommentTree::empty(), &config, "", false),
            "-.inf"
        );

        // #1064/#1071: the plain `Float` arm, a *computed* non-finite: Go's spelling at the root.
        assert_eq!(
            emit_yaml_value(
                &OwnedValue::Float(f64::NAN),
                &CommentTree::empty(),
                &config,
                "",
                false
            ),
            "NaN"
        );
        assert_eq!(
            emit_yaml_value(
                &OwnedValue::Float(f64::INFINITY),
                &CommentTree::empty(),
                &config,
                "",
                false
            ),
            "+Inf"
        );
        assert_eq!(
            emit_yaml_value(
                &OwnedValue::Float(f64::NEG_INFINITY),
                &CommentTree::empty(),
                &config,
                "",
                false
            ),
            "-Inf"
        );

        // #1071: nested, a computed non-finite carries the `!!float` tag it needs to read back.
        assert_eq!(
            emit_yaml_value_at_depth(
                &OwnedValue::Float(f64::INFINITY),
                &CommentTree::empty(),
                &config,
                "",
                false,
                1,
                "",
            ),
            "!!float +Inf"
        );

        // #1071: the `style` writes spell a computed non-finite the way yq prints it.
        assert_eq!(
            plain_scalar_text(&OwnedValue::Float(f64::NEG_INFINITY)).as_deref(),
            Some("-Inf")
        );
        assert_eq!(
            plain_scalar_text(&OwnedValue::NumberLiteral(
                NumberRepr::Float(f64::INFINITY),
                "+.inf".into()
            ))
            .as_deref(),
            Some("+.inf")
        );

        // #1071: a document `.INF`/`.NaN` echoes its own bytes.
        for literal in ["-.INF", "+.inf", ".NaN"] {
            let value = OwnedValue::from_number_literal_plain(literal);
            assert!(
                matches!(value, OwnedValue::Null),
                "plain parse cannot read {literal}"
            );
        }
        let nan = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".NaN".into());
        assert_eq!(
            emit_yaml_value(&nan, &CommentTree::empty(), &config, "", false),
            ".NaN"
        );
    }

    /// Pins the flow-style Array/Object arms' comment threading (#710):
    /// `comments.at_index`/`comments.field` must recurse correctly. Since #2708
    /// a flow collection places an element's line comment the way go-yaml
    /// does -- after a comma for a scalar, after the closing bracket for a
    /// collection -- instead of dropping it; the expectation below is what
    /// yq v4.53.3 prints for the same write (`[{k: 1}]` with `.[0].k` and
    /// `.[0]` commented).
    #[test]
    fn test_emit_yaml_value_flow_style_places_element_comments() {
        let config = OutputConfig {
            output_format: OutputFormat::Yaml,
            compact: true,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: "  ".to_string(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
        };

        let mut obj = IndexMap::new();
        obj.insert("k".to_string(), OwnedValue::Int(1));
        let value = OwnedValue::array_from(vec![OwnedValue::Object(obj.into())]);

        let mut obj_comments = IndexMap::new();
        obj_comments.insert(
            "k".to_string(),
            CommentTree::leaf(NodeMeta::from_comment_and_style(
                Some("# k trailing".to_string()),
                "",
            )),
        );
        let comments = CommentTree::array(
            NodeMeta::empty(),
            vec![CommentTree::object(
                NodeMeta::from_comment_and_style(Some("# obj trailing".to_string()), ""),
                obj_comments,
                IndexMap::new(),
            )],
        );

        assert_eq!(
            emit_yaml_value(&value, &comments, &config, "", true),
            "[{k: 1, # k trailing\n} # obj trailing\n]"
        );
    }

    #[test]
    fn test_yaml_to_owned_value_bool() {
        let yaml = b"active: true";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    assert_eq!(map.get("active"), Some(&OwnedValue::Bool(true)));
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_null() {
        let yaml = b"value: null";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    assert_eq!(map.get("value"), Some(&OwnedValue::Null));
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_flow_sequence() {
        // Flow-style sequence
        let yaml = b"items: [one, two, three]";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    if let Some(OwnedValue::Array(arr)) = map.get("items") {
                        assert_eq!(arr.len(), 3);
                        assert_eq!(arr[0], OwnedValue::String("one".to_string().into()));
                        assert_eq!(arr[1], OwnedValue::String("two".to_string().into()));
                        assert_eq!(arr[2], OwnedValue::String("three".to_string().into()));
                    } else {
                        panic!("expected array for items, got {:?}", map.get("items"));
                    }
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_flow_nested() {
        // Flow-style nested mapping
        let yaml = b"person: {name: Alice, age: 30}";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    if let Some(OwnedValue::Object(person)) = map.get("person") {
                        assert_eq!(
                            person.get("name"),
                            Some(&OwnedValue::String("Alice".to_string().into()))
                        );
                        assert_eq!(person.get("age"), Some(&OwnedValue::Int(30)));
                    } else {
                        panic!("expected object for person");
                    }
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_block_sequence() {
        // Block-style nested sequence (value on next line)
        let yaml = b"items:\n  - one\n  - two\n  - three";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    if let Some(OwnedValue::Array(arr)) = map.get("items") {
                        assert_eq!(arr.len(), 3);
                        assert_eq!(arr[0], OwnedValue::String("one".to_string().into()));
                        assert_eq!(arr[1], OwnedValue::String("two".to_string().into()));
                        assert_eq!(arr[2], OwnedValue::String("three".to_string().into()));
                    } else {
                        panic!("expected array for items, got {:?}", map.get("items"));
                    }
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_block_nested_mapping() {
        // Block-style nested mapping (value on next line)
        let yaml = b"person:\n  name: Alice\n  age: 30";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    if let Some(OwnedValue::Object(person)) = map.get("person") {
                        assert_eq!(
                            person.get("name"),
                            Some(&OwnedValue::String("Alice".to_string().into()))
                        );
                        assert_eq!(person.get("age"), Some(&OwnedValue::Int(30)));
                    } else {
                        panic!("expected object for person, got {:?}", map.get("person"));
                    }
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    #[test]
    fn test_yaml_to_owned_value_deeply_nested() {
        // Deeply nested block-style structure
        let yaml = b"root:\n  level1:\n    level2:\n      value: deep";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc, _)) = docs.uncons_cursor() {
                let value = yaml_to_owned_value(doc).unwrap();
                if let OwnedValue::Object(map) = value {
                    if let Some(OwnedValue::Object(level1)) = map.get("root") {
                        if let Some(OwnedValue::Object(level2)) = level1.get("level1") {
                            if let Some(OwnedValue::Object(level3)) = level2.get("level2") {
                                assert_eq!(
                                    level3.get("value"),
                                    Some(&OwnedValue::String("deep".to_string().into()))
                                );
                            } else {
                                panic!("expected object for level2");
                            }
                        } else {
                            panic!("expected object for level1");
                        }
                    } else {
                        panic!("expected object for root");
                    }
                } else {
                    panic!("expected object");
                }
            }
        }
    }

    // Tests for the generic evaluator integration

    /// Evaluate YAML through the production path and flatten per-document groups.
    fn eval_yaml(bytes: &[u8], expr: &Expr) -> Vec<OwnedValue> {
        eval_yaml_with_comments(bytes, expr)
            .into_iter()
            .map(|(v, _)| v)
            .collect()
    }

    /// Like [`eval_yaml`], but keeps each result's parallel `CommentTree`
    /// (issue #710) instead of discarding it.
    fn eval_yaml_with_comments(bytes: &[u8], expr: &Expr) -> Vec<ResultWithComments> {
        let (groups, _) = evaluate_yaml_direct_filtered(
            bytes,
            expr,
            None,
            &mut ErrorSink::default(),
            DirectEvalOptions {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
            },
        )
        .unwrap();
        groups.into_iter().flatten().collect()
    }

    #[test]
    fn reshape_presentation_reports_a_failed_replay_only_once() {
        let expr = jq::parse_with_mode("with_entries(.) | . + \"x\"", jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let (groups, _) = evaluate_yaml_direct_filtered(
            b"\"a\": 'x'\n",
            &expr,
            None,
            &mut sink,
            DirectEvalOptions {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
            },
        )
        .unwrap();
        assert!(groups.into_iter().flatten().next().is_none());
        assert_eq!(sink.report_count(), 1);
    }

    #[test]
    fn test_evaluate_yaml_identity() {
        let yaml = b"name: Alice\nage: 30";
        let expr = Expr::Identity;
        let results = eval_yaml(yaml, &expr);

        assert_eq!(results.len(), 1);
        if let OwnedValue::Object(map) = &results[0] {
            assert_eq!(
                map.get("name"),
                Some(&OwnedValue::String("Alice".to_string().into()))
            );
            assert_eq!(map.get("age"), Some(&OwnedValue::Int(30)));
        } else {
            panic!("expected object, got {:?}", results[0]);
        }
    }

    #[test]
    fn test_evaluate_yaml_field() {
        let yaml = b"name: Alice\nage: 30";
        let expr = Expr::Field("name".to_string());
        let results = eval_yaml(yaml, &expr);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0], OwnedValue::String("Alice".to_string().into()));
    }

    #[test]
    fn test_evaluate_yaml_line_builtin() {
        use succinctly::jq::Builtin;

        let yaml = b"name: Alice\nage: 30";
        let expr = Expr::Builtin(Builtin::Line);
        let results = eval_yaml(yaml, &expr);

        assert_eq!(results.len(), 1);
        // The mapping starts at line 1
        assert_eq!(results[0], OwnedValue::Int(1));
    }

    #[test]
    fn test_evaluate_yaml_pipe() {
        let yaml = b"users:\n  - name: Alice\n  - name: Bob";
        // .users | .[0] | .name
        let expr = Expr::Pipe(
            vec![
                Expr::Field("users".to_string()),
                Expr::index(0),
                Expr::Field("name".to_string()),
            ]
            .into(),
        );
        let results = eval_yaml(yaml, &expr);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0], OwnedValue::String("Alice".to_string().into()));
    }

    #[test]
    fn test_slurp_multi_doc_yaml() {
        // Test slurp behavior by parsing multi-doc YAML manually
        let yaml = b"---\nname: Alice\n---\nname: Bob\n---\nname: Charlie";
        let inputs = parse_input(yaml, InputFormat::Yaml, false).unwrap();

        // Multi-doc YAML should parse into 3 documents
        assert_eq!(inputs.len(), 3);

        // When slurped, they become an array
        let slurped = OwnedValue::array_from(inputs);
        if let OwnedValue::Array(arr) = slurped {
            assert_eq!(arr.len(), 3);

            // Verify each document
            if let OwnedValue::Object(map) = &arr[0] {
                assert_eq!(
                    map.get("name"),
                    Some(&OwnedValue::String("Alice".to_string().into()))
                );
            } else {
                panic!("expected object");
            }
            if let OwnedValue::Object(map) = &arr[1] {
                assert_eq!(
                    map.get("name"),
                    Some(&OwnedValue::String("Bob".to_string().into()))
                );
            } else {
                panic!("expected object");
            }
            if let OwnedValue::Object(map) = &arr[2] {
                assert_eq!(
                    map.get("name"),
                    Some(&OwnedValue::String("Charlie".to_string().into()))
                );
            } else {
                panic!("expected object");
            }
        } else {
            panic!("expected array");
        }
    }

    #[test]
    fn test_slurp_with_length() {
        // Test that slurped docs can have length computed
        let yaml = b"---\nname: Alice\n---\nname: Bob\n---\nname: Charlie";
        let inputs = parse_input(yaml, InputFormat::Yaml, false).unwrap();
        let slurped = OwnedValue::array_from(inputs);

        let expr = succinctly::jq::parse("length").unwrap();
        let results = evaluate_input(&slurped, &expr, &mut ErrorSink::default()).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0], OwnedValue::Int(3));
    }

    #[test]
    fn test_explicit_empty_key() {
        // Test explicit key syntax with empty key
        // YAML: ?\n: value
        let yaml = b"?\n: value\n";
        let inputs = parse_input(yaml, InputFormat::Yaml, false).unwrap();

        assert_eq!(inputs.len(), 1);
        if let OwnedValue::Object(map) = &inputs[0] {
            println!("map len: {}", map.len());
            for (k, v) in map {
                println!("  key={k:?}, value={v:?}");
            }
            assert_eq!(map.len(), 1);
            // Empty key (null key in YAML becomes empty string in our representation)
            // The key should be preserved - could be "" or "null" depending on conversion
            // Let's check what we have
            assert!(map.contains_key("") || map.contains_key("null"));
        } else {
            panic!("expected object, got {:?}", inputs[0]);
        }
    }

    #[test]
    fn test_explicit_empty_key_direct_eval() {
        // Test explicit key syntax with direct YAML evaluation
        let yaml = b"?\n: value\n";
        let expr = Expr::Identity;
        let results = eval_yaml(yaml, &expr);

        assert_eq!(results.len(), 1);
        if let OwnedValue::Object(map) = &results[0] {
            println!("direct eval map len: {}", map.len());
            for (k, v) in map {
                println!("  key={k:?}, value={v:?}");
            }
            assert_eq!(map.len(), 1, "expected 1 key but got {} keys", map.len());
        } else {
            panic!("expected object, got {:?}", results[0]);
        }
    }

    /// The pristine tree and value of a one-document YAML text, as `evaluate_yaml_cursor_core`
    /// snapshots them before a write; `silent` holds the empty tree for each subtree that says
    /// nothing, as the snapshot does when nothing reads the tree by position or by shape (#6880).
    fn snapshot_of(yaml: &[u8], collapse_silent: bool) -> (OwnedValue, CommentTree) {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        let YamlValue::Sequence(docs) = root.value() else {
            panic!("expected a document sequence");
        };
        let (doc, _) = docs.uncons_cursor().expect("one document");
        let built = if collapse_silent {
            to_owned_with_comments_pruned::<_, YqSemantics>(&doc.value(), Some(&doc))
        } else {
            to_owned_with_comments::<_, YqSemantics>(&doc.value(), Some(&doc))
        };
        built.unwrap()
    }

    fn pristine_of(yaml: &[u8]) -> (OwnedValue, CommentTree) {
        snapshot_of(yaml, false)
    }

    fn pristine_pruned_of(yaml: &[u8]) -> (OwnedValue, CommentTree) {
        snapshot_of(yaml, true)
    }

    /// A block-style YAML `OutputConfig` for the tests that emit a value.
    fn block_yaml_config() -> OutputConfig {
        OutputConfig {
            output_format: OutputFormat::Yaml,
            compact: false,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: "  ".to_string(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
        }
    }

    /// #6880: the pruned snapshot is the dense one with each silent subtree held as the empty
    /// tree, and `reconcile_presentation` over it answers what it answers over the dense one,
    /// for a write that keeps every container's kind (the shortcut) and for one that changes a
    /// kind (which takes its own arm).
    #[test]
    fn reconcile_over_a_pruned_pristine_tree_matches_the_dense_one_6880() {
        let text =
            b"# head\na:\n  b:\n    - 1\n    - 2\n  c: x # kept\nd:\n  - e: 1\n  - e: 2\nf: 3\n";
        let (value, dense) = pristine_of(text);
        let (pruned_value, pruned) = pristine_pruned_of(text);
        assert_eq!(value, pruned_value);
        assert!(
            matches!(dense.field("d"), CommentTree::Array(..)),
            "the dense tree holds a node for each node of the document"
        );
        assert!(
            matches!(pruned.field("d"), CommentTree::Silent(SilentKind::Array)),
            "a silent subtree is one word"
        );
        assert_eq!(pruned.field("a").field("c").own(), Some("# kept"));
        assert_eq!(pruned.own(), dense.own());
        // Writes that keep every container's kind: the same value, a key added and a key
        // removed, an array grown and shrunk.
        let config = block_yaml_config();
        for (written, silent_d) in [
            (
                b"a:\n  b:\n    - 1\n    - 2\n  c: x\nd:\n  - e: 1\n  - e: 2\nf: 3\n".as_slice(),
                true,
            ),
            (
                b"a:\n  b:\n    - 1\n    - 2\n    - 3\n  z: 9\nd:\n  - e: 1\nf: 3\ng:\n  h: 1\n"
                    .as_slice(),
                true,
            ),
        ] {
            let (result, _) = pristine_of(written);
            let dense_out = reconcile_presentation(&value, &dense, &result, &[]);
            let pruned_out = reconcile_presentation(&value, &pruned, &result, &[]);
            // The silent part of the result is one word where the dense walk built its nodes.
            if silent_d {
                assert!(matches!(dense_out.field("d"), CommentTree::Array(..)));
                assert!(matches!(pruned_out.field("d"), CommentTree::Silent(_)));
            }
            // Emitted the same: every node reads the same through the tree's accessors.
            let dense_text = emit_yaml_value(&result, &dense_out, &config, "", false);
            let pruned_text = emit_yaml_value(&result, &pruned_out, &config, "", false);
            assert_eq!(dense_text, pruned_text);
        }
        // A scalar written over a container (the kind changes) goes through the kind-change arm
        // either way, and answers the same.
        let scalar = OwnedValue::Int(1);
        let dense_out = reconcile_presentation(&value, &dense, &scalar, &[]);
        let pruned_out = reconcile_presentation(&value, &pruned, &scalar, &[]);
        assert_eq!(format!("{dense_out:?}"), format!("{pruned_out:?}"));
    }

    /// #6880: the snapshot collapses only for a write that reads the tree by neither position nor
    /// shape: a literal or computed `=`, `|=`, `+=` and `del` do; a plain `=` from a read copies a
    /// source subtree's presentation and does not.
    #[test]
    fn assign_reads_tree_by_shape_names_the_plain_copies_only_6880() {
        let reads = |filter: &str| {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            assign_reads_tree_by_shape(&expr)
        };
        for filter in [".zzz = 1", ".a = {\"b\": [1]}", ".a.b = \"x\" | .c = 2"] {
            assert!(!reads(filter), "{filter} copies no source");
        }
        for filter in [
            ".c = .a",
            ".c = .a.x",
            ".c = (.b // 0)",
            ".a = 1 | .c = .a",
            ".c = .a + 1",
        ] {
            assert!(reads(filter), "{filter} may copy a source");
        }
        for filter in [".a |= . + 1", ".a += 1", "del(.a)", ".a.b |= \"x\"", "."] {
            assert!(!reads(filter), "{filter} is not a plain assignment");
        }
    }

    /// #6880: a comment above an array element's dash lands on the first member of the mapping
    /// the element holds, which the tree has to line up with its value for, so a `- # note`
    /// element is never collapsed before it is attached.
    #[test]
    fn a_dash_comment_keeps_its_element_in_the_pruned_tree_6880() {
        let (_, pruned) = pristine_pruned_of(b"- # note\n  a: 1\n  b: 2\n- c: 3\n");
        assert!(
            matches!(pruned.at_index(0), CommentTree::Object(..)),
            "the commented element keeps its nodes"
        );
        assert!(
            matches!(pruned.at_index(1), CommentTree::Silent(SilentKind::Object)),
            "the silent element beside it is one word"
        );
    }

    /// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
    fn linear_array_nest(depth: usize) -> OwnedValue {
        let mut v = OwnedValue::Null;
        for _ in 0..depth {
            v = OwnedValue::array_from(vec![v]);
        }
        v
    }

    /// #1005: `result_value` is a filter's evaluated output (e.g. a
    /// `reduce` accumulator growing one level per iteration), which has no
    /// adversarial *document* behind it — `reconcile_presentation` must
    /// independently refuse to recurse past the same limit rather than
    /// overflow the stack. `pristine_tree` is `CommentTree::empty()` here
    /// since only `pristine_value`'s/`result_value`'s own nesting drives
    /// the recursion depth (`CommentTree::at_index` on a non-`Array` variant
    /// falls back to the empty tree at every level, which is exactly what a
    /// computed value with no live cursor of its own already looks like).
    #[test]
    fn reconcile_presentation_panics_past_nesting_depth_limit_1005() {
        use succinctly::jq::MAX_VALUE_TREE_DEPTH;

        let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        let under_tree = styled_comment_tree_nest(MAX_VALUE_TREE_DEPTH - 1);
        let _ = reconcile_presentation(&under, &under_tree, &under, &[]);

        let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let over_tree = styled_comment_tree_nest(MAX_VALUE_TREE_DEPTH);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            reconcile_presentation(&over, &over_tree, &over, &[])
        }));
        assert!(
            result.is_err(),
            "reconcile_presentation should panic at MAX_VALUE_TREE_DEPTH"
        );
    }

    /// #1017: `emit_yaml_value` (the YAML-target default output emitter —
    /// see its own doc comment) had no guard, reachable on a value
    /// constructed via `reduce`/`foreach`/etc. with no adversarial document
    /// involved.
    #[test]
    fn emit_yaml_value_panics_past_nesting_depth_limit_1017() {
        // 8 MiB, four times a test thread's default: about 21 KiB for each of the 383 levels,
        // still a pin on a runaway frame. The default 2 MiB left about 5 KiB a level, a margin that
        // coverage instrumentation and the code around it moved enough to overflow on Linux ARM64
        // in a change that touched no emitter code (#5531).
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(emit_yaml_value_panics_past_nesting_depth_limit_1017_body)
            .expect("spawn")
            .join()
            .expect("the body asserts the panic itself");
    }

    fn emit_yaml_value_panics_past_nesting_depth_limit_1017_body() {
        use succinctly::jq::MAX_VALUE_TREE_DEPTH;

        let config = OutputConfig {
            output_format: OutputFormat::Yaml,
            compact: false,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: String::new(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
        };

        let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        let _ = emit_yaml_value(&under, &CommentTree::empty(), &config, "", false);

        let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            emit_yaml_value(&over, &CommentTree::empty(), &config, "", false)
        }));
        assert!(
            result.is_err(),
            "emit_yaml_value should panic at MAX_VALUE_TREE_DEPTH"
        );
    }

    /// Run `body` on a thread with a real 64 MiB stack, registered as the native-stack floor's
    /// budget and armed the way `run_yq` arms it (#5876). Returns what `body` returns.
    fn on_the_floor<R: Send + 'static>(body: impl FnOnce() -> R + Send + 'static) -> R {
        const STACK: usize = 64 * 1024 * 1024;
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                succinctly::jq::with_stack_budget(STACK, || {
                    succinctly::jq::with_value_depth_on_stack_floor(body)
                })
            })
            .expect("spawn")
            .join()
            .expect("the body catches the walk's own panic")
    }

    /// The message of the depth-guard panic `walk` raises, or `None` if it returns.
    fn depth_guard_message_of(walk: impl FnOnce()) -> Option<String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(walk))
            .err()
            .map(|payload| {
                depth_guard_panic_message(&*payload).expect("only a depth guard may panic here")
            })
    }

    /// #5876: with the floor armed, the presentation and emission walks pass the 384-level
    /// constant and refuse only where their own frames have spent half the stack, with the
    /// floor's message -- the panic `run_yq` reports as a clean error -- not a stack overflow.
    #[test]
    fn yq_walks_over_a_built_value_are_bounded_by_the_floor_5876() {
        let config = OutputConfig {
            output_format: OutputFormat::Yaml,
            compact: false,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: String::new(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
        };
        let refusal = succinctly::jq::STACK_FLOOR_NESTING_MESSAGE;
        let (reconcile, emit) = on_the_floor(move || {
            use succinctly::jq::MAX_VALUE_TREE_DEPTH;
            // Past the constant, well inside the floor: both walks answer.
            let past = linear_array_nest(MAX_VALUE_TREE_DEPTH + 600);
            let past_tree = styled_comment_tree_nest(MAX_VALUE_TREE_DEPTH + 600);
            let answered = depth_guard_message_of(|| {
                let _ = reconcile_presentation(&past, &past_tree, &past, &[]);
                let _ = reconcile_presentation(
                    &past,
                    &CommentTree::Silent(SilentKind::Array),
                    &past,
                    &[],
                );
                let _ = emit_yaml_value(&past, &CommentTree::empty(), &config, "", false);
            });
            assert_eq!(answered, None, "the walks stop at the constant");
            // Far past what 32 MiB (half the stack) can hold at any frame size. The dense arms
            // spend a few KiB a level, so a tree that says something at every level of 100,000
            // reaches the floor; over a silent tree the shortcut's own walk has to, at 2,000,000.
            let deep = linear_array_nest(100_000);
            let deep_tree = styled_comment_tree_nest(100_000);
            let dense = depth_guard_message_of(|| {
                let _ = reconcile_presentation(&deep, &deep_tree, &deep, &[]);
            });
            assert_eq!(
                dense.as_deref(),
                Some(succinctly::jq::STACK_FLOOR_NESTING_MESSAGE)
            );
            let far = linear_array_nest(2_000_000);
            let reconcile = depth_guard_message_of(|| {
                let _ = reconcile_presentation(
                    &far,
                    &CommentTree::Silent(SilentKind::Array),
                    &far,
                    &[],
                );
            });
            let emit = depth_guard_message_of(|| {
                let _ = emit_yaml_value(&far, &CommentTree::empty(), &config, "", false);
            });
            (reconcile, emit)
        });
        assert_eq!(reconcile.as_deref(), Some(refusal));
        assert_eq!(emit.as_deref(), Some(refusal));
    }

    /// #3278, #5876: `run_yq` arms the native-stack floor, but a thread that registered no floor
    /// (every library embedder, and this unit test) keeps the 384-level bound exactly. A value
    /// built past it and then written reaches the emission pipeline's depth assert, a panic with
    /// no `Result` to thread it through, and `run_yq` reports exactly that panic as yq's own error
    /// status instead of an uncaught exit 101. The CLI's registered floor moves where this fires
    /// (see `yq_walks_over_a_built_value_are_bounded_by_the_floor_5876`), not whether it is caught.
    #[test]
    fn run_yq_reports_a_deep_built_value_without_a_floor_as_a_clean_error_3278() {
        // A large stack with no floor registered on it: a debug build's evaluator frames for a
        // recursive `def` run to hundreds of KiB a level, so 400 levels overflow the default
        // 2 MiB test thread (and 64 MiB) long before the depth assert is reached. The CLI gives a
        // debug build 2 GiB for the same reason; this is address space until a page is touched.
        std::thread::Builder::new()
            .stack_size(1024 * 1024 * 1024)
            .spawn(|| {
                use clap::Parser;
                let dir = tempfile::tempdir().expect("tempdir");
                let input = dir.path().join("in.yaml");
                std::fs::write(&input, "a: 1\n").expect("write input");
                let deep = "def deep(m): if m == 0 then . else [deep(m - 1)] end; deep(400)";
                let command = crate::cli::YqCommand::parse_from([
                    "yq",
                    "--jq-extensions",
                    "-o",
                    "json",
                    "-I0",
                    deep,
                    input.to_str().expect("utf-8 path"),
                ]);
                let code = run_yq(command).expect("a clean exit status, not an error or a panic");
                assert_eq!(code, exit_codes::YQ_FAILURE);
            })
            .expect("spawn")
            .join()
            .expect("run_yq returns instead of unwinding");
    }

    /// `{"k":{"k":...{}...}}`, `depth` levels of `"k"` nesting, terminating
    /// in `{}` -- mirrors `eval_generic.rs`'s own `linear_nest`.
    fn linear_json_nest(depth: usize) -> String {
        format!("{}{{}}{}", "{\"k\":".repeat(depth), "}".repeat(depth))
    }

    /// #999: `to_owned_canonicalizing_numbers` is a genuinely separate
    /// recursion from `to_owned` (kept local to this file rather than
    /// added to the shared library, #999 review), so its own
    /// `check_nesting_depth` call needed its own pinning test. 255/256,
    /// not `MAX_VALUE_TREE_DEPTH`'s 384: this walks a `DocumentCursor`
    /// directly, the same recursion shape `to_owned_at_depth` guards with
    /// the tighter `MAX_NESTING_DEPTH`, not the looser guard the old
    /// two-pass code's *second* pass (over an already-materialized
    /// `OwnedValue` tree) used.
    ///
    /// Updated for #2282: this guard now returns a catchable `EvalError`
    /// rather than panicking (`check_nesting_depth`, not
    /// `assert_nesting_depth`) -- see that call site's own doc comment for
    /// why. `catch_unwind` is no longer needed or correct here.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_past_nesting_depth_limit_999() {
        let json = linear_json_nest(255);
        let index = JsonIndex::build(json.as_bytes());
        let cursor = index.root(json.as_bytes());
        let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
        assert!(matches!(owned, OwnedValue::Object(_)));

        let json = linear_json_nest(256);
        let index = JsonIndex::build(json.as_bytes());
        let cursor = index.root(json.as_bytes());
        let result = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0);
        assert!(
            result.is_err(),
            "to_owned_canonicalizing_numbers should raise a catchable error at depth 256"
        );
    }

    /// #999: `to_owned_canonicalizing_numbers` collapses every number
    /// straight to `Int`/`Float`, unlike `to_owned`'s `NumberLiteral` --
    /// pins the exact behavior the fused single-pass replaces `to_owned` +
    /// `canonicalize_json_numbers`'s two-pass sequence with
    /// (`yq_cli_tests.rs`'s golden/CLI tests cover the end-to-end CLI
    /// behavior; this pins the function's own contract directly).
    #[test]
    fn to_owned_canonicalizing_numbers_collapses_number_literals() {
        let json = br#"{"int": 1, "float": 1.50, "exp": 1e2, "neg": -3, "arr": [1.0, 2], "s": "x", "b": true, "n": null}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
        let OwnedValue::Object(map) = owned else {
            panic!("expected an object")
        };
        assert_eq!(map.get("int"), Some(&OwnedValue::Int(1)));
        assert_eq!(map.get("float"), Some(&OwnedValue::Float(1.5)));
        assert_eq!(map.get("exp"), Some(&OwnedValue::Float(100.0)));
        assert_eq!(map.get("neg"), Some(&OwnedValue::Int(-3)));
        assert_eq!(
            map.get("arr"),
            Some(&OwnedValue::Array(
                vec![OwnedValue::Float(1.0), OwnedValue::Int(2)].into()
            ))
        );
        assert_eq!(
            map.get("s"),
            Some(&OwnedValue::String("x".to_string().into()))
        );
        assert_eq!(map.get("b"), Some(&OwnedValue::Bool(true)));
        assert_eq!(map.get("n"), Some(&OwnedValue::Null));

        // No `NumberLiteral` anywhere in the result -- every number
        // collapsed, unlike `to_owned`'s own output for the same input.
        for v in map.values() {
            assert!(
                !matches!(v, OwnedValue::NumberLiteral(..)),
                "found a NumberLiteral in canonicalized output: {v:?}"
            );
        }
    }

    /// #999 review: `to_owned_canonicalizing_numbers_at_depth`'s `as_i64`/
    /// `as_f64` fallback arms (reached when `number_literal()` returns
    /// `None`) looked unreachable via JSON at first glance -- but the
    /// semi-index scanner accepts a *wider* set of number spans than
    /// `is_valid_number`'s strict RFC 8259 check (#966's own doc comment on
    /// `number_literal()`), and `as_i64`/`as_f64` parse that same raw span
    /// with Rust's own, more lenient `str::parse`. A trailing- or
    /// leading-dot span (`5.`, `.5`) is exactly that: RFC 8259 requires a
    /// digit on both sides of the decimal point, so `is_valid_number`
    /// rejects it and `number_literal()` returns `None` -- but Rust's
    /// `f64::from_str` accepts both forms outright, so `as_f64` succeeds
    /// where the strict path declined. Confirmed live (`succinctly yq
    /// --input-format json 'to_entries'`) before writing this as a unit
    /// test: real yq's JSON reader rejects the leading-dot span as a parse
    /// error, unlike this crate's lenient semi-indexer, so `.5` pins *this*
    /// crate's own accepted behavior. The trailing-dot one is oracle-matched
    /// since #6063: `{"n":5.}` is `{"n":5}` in yq's `-p json` reader, so the
    /// whole-valued span is the integer and the fractional one stays a float.
    #[test]
    fn to_owned_canonicalizing_numbers_falls_back_to_as_f64_for_lenient_spans() {
        for (json, whole) in [
            (br#"{"n": 5.}"#.as_slice(), true),
            (br#"{"n": -0.}"#.as_slice(), true),
            (br#"{"n": .5}"#.as_slice(), false),
        ] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let owned =
                to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
            let OwnedValue::Object(map) = owned else {
                panic!("expected an object for {json:?}")
            };
            assert!(
                if whole {
                    matches!(map.get("n"), Some(OwnedValue::Int(_)))
                } else {
                    matches!(map.get("n"), Some(OwnedValue::Float(_)))
                },
                "unexpected number for {json:?}, got {:?}",
                map.get("n")
            );
        }
    }

    /// #999 review, flipped by #3222: a span that is no number at all
    /// (multiple decimal points, a bare minus, a trailing exponent marker
    /// with no digits, ...) used to fall through every arm to `Null`. The
    /// index now reads it as an error value, so this materializer raises a
    /// decode failure -- real yq's JSON reader rejects the document too
    /// (`strconv.ParseFloat: parsing "1.2.3": invalid syntax`), and so does
    /// `to_owned`.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_unparseable_spans_3222() {
        for json in [
            br#"{"n": 1.2.3}"#.as_slice(),
            br#"{"n": 1-2}"#.as_slice(),
            br#"{"n": 1e}"#.as_slice(),
        ] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
                .expect_err("a malformed number must not materialize");
            assert!(err.is_decode_failure(), "{json:?}: {err:?}");
        }
    }

    /// #1975: `to_owned_canonicalizing_numbers` (the `parse_input` bridge
    /// behind `--input-format json` under `--slurp`/`--eval-all`) had
    /// neither the #1677 malformed-`,`/`:` delimiter check nor the #1194
    /// unpaired-tail check at all -- unlike its `eval_generic::to_owned_at_depth`
    /// sibling this function's own doc comment claims to mirror. Confirmed
    /// live before this fix: `yq --input-format json --slurp -o=json '.[0] |
    /// keys_unsorted'` on `{"a" 1, "b": 2}` silently returned `["a","b"]`
    /// with exit 0, where every other route into the evaluator (`jq`,
    /// `jq --slurp`, `yq --input-format json` without `--slurp`) correctly
    /// raised.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_malformed_delimiter_1975() {
        for json in [
            &br#"{"a" 1, "b": 2}"#[..], // missing ':'
            &br#"{"a": 1 "b": 2}"#[..], // missing ','
            &br#"{"a"}"#[..],           // unpaired tail
        ] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
                .expect_err(&format!("{json:?} is not well-formed JSON"));
        }

        // Well-formed data is unaffected.
        let json = br#"{"a": 1, "b": 2}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
        assert_eq!(
            owned,
            OwnedValue::Object(
                IndexMap::from([
                    ("a".to_string(), OwnedValue::Int(1)),
                    ("b".to_string(), OwnedValue::Int(2)),
                ])
                .into()
            )
        );

        // The array arm has the identical gap for a missing ','.
        let json = br"[1 2, 3]";
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("a missing ',' between array elements is not well-formed JSON");
    }

    /// #1975 review round 1: two more gaps in the same function, found by
    /// comparing against `eval_generic::to_owned_at_depth` field-by-field
    /// rather than trusting this function's own "mirrors exactly" doc
    /// comment. Both used to silently drop or null out a structurally
    /// invalid document instead of raising, the same #1194 class the
    /// delimiter-fault fix above addresses.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_structural_faults_1975() {
        // A key JSON's grammar never allowed at all (not a decode failure --
        // a bare, non-string key) used to be silently dropped along with its
        // value, the exact `if let Some(key) = ... {}`-no-`else` pattern
        // #1679 already fixed at five other call sites.
        let json = br#"{"a": 1, 123: 2, "b": 3}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("a non-string key is not well-formed JSON");

        // A structurally malformed value token (not a decode failure -- a
        // span the semi-index could not classify as any JSON token) used to
        // materialize as `null` instead of raising.
        let json = br"[xyz123]";
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("an unclassifiable value token is not well-formed JSON");
    }

    /// #2262: `to_owned_canonicalizing_numbers` gained #1975's #1677/#1194
    /// checks, but never #2211's `container_gap_ok` or #2243's
    /// `trailing_element_gap_ok` -- unlike its `eval_generic::
    /// to_owned_cursor_at_depth` counterpart, which has both. This is the
    /// live, CLI-reachable half of #2262: confirmed before this fix,
    /// `echo '[1,]' | succinctly yq --slurp --input-format json -o json
    /// '.[0]'` printed `1` at exit 0, where real yq (v4.53.3, `yq eval-all
    /// -p json -o json '.[0]' -`) rejects the document outright.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_trailing_comma_2262() {
        for json in [&br"[1,]"[..], &br#"{"a":1,}"#[..]] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).expect_err(
                &format!("{json:?}: a trailing comma after a real last child is not JSON"),
            );
        }

        // Well-formed data is unaffected.
        let json = br#"{"a":1,"b":2}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
        assert_eq!(
            owned,
            OwnedValue::Object(
                IndexMap::from([
                    ("a".to_string(), OwnedValue::Int(1)),
                    ("b".to_string(), OwnedValue::Int(2)),
                ])
                .into()
            )
        );
        let json = br"[1,2,3]";
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        assert_eq!(
            to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap(),
            OwnedValue::Array(
                vec![OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3),].into()
            )
        );
    }

    /// #2781: a stray `,` with *zero* real children (`[,]`, `{,}`) at the
    /// *true top level* now raises, closing the one case #2403 left --
    /// `parse_input`'s JSON arm always holds the root cursor, it just was
    /// not being passed through to this function, so `tail_gap_ok` fell back
    /// to the cursor-less `child_tail_gap_ok`, which can only see a last
    /// child and so missed an empty container's own stray comma. With the
    /// root cursor threaded down, `container_tail_gap_ok` closes it exactly
    /// as it already did for every nested container (#2403). The `{,}` row
    /// is a deliberate behavior change beyond `[,]`, not a side effect:
    /// real yq accepts top-level `{,}` (`{}`), but this function's nested
    /// arm already rejected `{"a":{,}}` before this fix (`{,}` remains
    /// accepted only at the top level) -- passing the root cursor makes the
    /// top level consistent with every level below it rather than carving
    /// out an exception to preserve an accidental agreement with the
    /// reference. That mapping-grammar divergence is recorded under #2777,
    /// not reintroduced here as a special case.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_top_level_stray_comma_in_empty_container_2781() {
        for json in [&br"[,]"[..], &br"{,}"[..]] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
                .expect_err("a stray comma in a top-level empty container is not JSON");
            assert!(
                err.message.contains("Invalid JSON text"),
                "{json:?}: message: {}",
                err.message
            );
        }
    }

    /// #2781 regression guard: a well-formed top-level empty container
    /// (`[]`, `{}`) -- including with inner whitespace, the shape most
    /// likely to false-positive against the check above -- is unaffected.
    #[test]
    fn to_owned_canonicalizing_numbers_wellformed_top_level_empty_container_unaffected_2781() {
        for json in [&br"[]"[..], &br"[ ]"[..], &br"{}"[..], &br"{ }"[..]] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
                .unwrap_or_else(|e| panic!("{json:?}: expected Ok, got {e:?}"));
            assert!(
                matches!(&owned, OwnedValue::Array(v) if v.is_empty())
                    || matches!(&owned, OwnedValue::Object(m) if m.is_empty()),
                "{json:?}: expected an empty container, got {owned:?}"
            );
        }
    }

    /// #2403: unlike the true top level (pinned above as a permanent,
    /// documented gap), a *nested* stray `,` in an empty container now
    /// raises -- every recursive call below the top level has a real cursor
    /// to the child it just resolved, which #2403 threads through as this
    /// function's own `cursor` parameter (the same fix #2358 already
    /// applied to `eval_generic::to_owned_at_depth`) specifically so
    /// `container_tail_gap_ok` (not `child_tail_gap_ok`'s weaker,
    /// cursor-less fallback) can close #2211's `{,}`/`[,]` check one level
    /// down. Confirmed live and CLI-reachable: `echo '{"a": [,]}' |
    /// succinctly yq --slurp --input-format json -o json '.[0]'` used to
    /// silently accept the document; real yq v4.53.3 rejects it.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_nested_stray_comma_in_empty_container_2403() {
        for json in [&br#"{"a": {,}}"#[..], &br#"{"a": [,]}"#[..]] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
                .expect_err("a stray comma in a nested empty container is not JSON");
            assert!(
                err.message.contains("Invalid JSON text"),
                "{json:?}: message: {}",
                err.message
            );
        }
    }

    /// #2403 regression guard: the pre-existing nested trailing-comma check
    /// (`{"a":1,}` / `[1,]`, #2262 -- already reachable at nested depth
    /// before #2403, via the same `last_field`/`last_elem` cursor
    /// `child_tail_gap_ok` always used) is unaffected by #2403 routing that
    /// check through `container_tail_gap_ok` instead, one level down.
    #[test]
    fn to_owned_canonicalizing_numbers_raises_on_nested_trailing_comma_2403() {
        for json in [&br#"{"a": {"b":1,}}"#[..], &br#"{"a": [1,]}"#[..]] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
                .expect_err("a stray trailing comma after a real nested child is not JSON");
            assert!(
                err.message.contains("Invalid JSON text"),
                "{json:?}: message: {}",
                err.message
            );
        }
    }

    /// #2403: ordinary well-formed nested containers -- including a nested
    /// empty container, the exact shape the new check above targets --
    /// round-trip unaffected.
    #[test]
    fn to_owned_canonicalizing_numbers_wellformed_nested_containers_unaffected_2403() {
        let json = br#"{"a": [1,2,{"b":3}], "c": {}, "d": []}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let expected = OwnedValue::Object(
            IndexMap::from([
                (
                    "a".to_string(),
                    OwnedValue::Array(
                        vec![
                            OwnedValue::Int(1),
                            OwnedValue::Int(2),
                            OwnedValue::Object(
                                IndexMap::from([("b".to_string(), OwnedValue::Int(3))]).into(),
                            ),
                        ]
                        .into(),
                    ),
                ),
                ("c".to_string(), OwnedValue::Object(IndexMap::new().into())),
                ("d".to_string(), OwnedValue::array()),
            ])
            .into(),
        );
        assert_eq!(
            to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap(),
            expected
        );
    }

    /// [`linear_comment_tree_nest`] where every level says something (a flow style), so
    /// `reconcile_presentation` takes its dense arms down the whole nest and not the shortcut over
    /// a silent tree (#6880): the walk whose recursive frame the depth guards bound.
    fn styled_comment_tree_nest(depth: usize) -> CommentTree {
        let mut t = CommentTree::empty();
        for _ in 0..depth {
            t = CommentTree::array(NodeMeta::from_comment_and_style(None, "flow"), vec![t]);
        }
        t
    }

    /// `depth` levels of single-child `CommentTree::Array` nesting, mirroring
    /// [`linear_array_nest`]'s `OwnedValue` shape.
    fn linear_comment_tree_nest(depth: usize) -> CommentTree {
        let mut t = CommentTree::empty();
        for _ in 0..depth {
            t = CommentTree::array(NodeMeta::empty(), vec![t]);
        }
        t
    }

    /// #3614: `-P` keeps the quoting of a string yq's encoder keeps quoted -- a YAML 1.1 bool
    /// spelling, in any case -- and remembers every other quoted string as a string, so one that
    /// reads as a timestamp or a number once plain is quoted. Plain scalars and non-strings
    /// carry no style.
    #[test]
    fn strip_presentation_style_keeps_bool_word_quotes_and_remembers_strings_3614() {
        for word in [
            "y", "Y", "yes", "Yes", "YES", "n", "No", "on", "ON", "off", "oFf", "yEs",
        ] {
            assert!(is_yaml_11_bool_word(word), "{word}");
        }
        for word in ["t", "f", "true", "null", "yesno", "", "ye", "of", "1"] {
            assert!(!is_yaml_11_bool_word(word), "{word}");
        }

        let leaf =
            |style: &'static str| CommentTree::leaf(NodeMeta::from_comment_and_style(None, style));
        let string = |s: &str| OwnedValue::String(s.to_string().into());
        let style_of = |value: &OwnedValue, style: &'static str| {
            strip_presentation_style(value, &leaf(style)).style()
        };
        assert_eq!(style_of(&string("yes"), "double"), "double");
        assert_eq!(style_of(&string("On"), "single"), "single");
        assert_eq!(
            style_of(&string("2001-12-14"), "double"),
            VALUE_STYLE_STRING
        );
        assert_eq!(style_of(&string("a"), "single"), VALUE_STYLE_STRING);
        // Plain, and not a string: nothing to remember.
        assert_eq!(style_of(&string("yes"), ""), "");
        assert_eq!(style_of(&OwnedValue::Int(1), "double"), "");
        // A value that does not match the tree's shape is read as `null`.
        let mismatched = CommentTree::array(
            NodeMeta::from_comment_and_style(None, "flow"),
            vec![leaf("double")],
        );
        let stripped = strip_presentation_style(&string("x"), &mismatched);
        assert_eq!(stripped.style(), "");
        assert_eq!(stripped.at_index(0).style(), "");

        // Keys: a quoted bool spelling keeps its style, any other quoted key is a string.
        let mut fields = IndexMap::new();
        fields.insert("on".to_string(), leaf(""));
        fields.insert("a".to_string(), leaf(""));
        fields.insert("n".to_string(), leaf(""));
        let mut keys = IndexMap::new();
        keys.insert(
            "on".to_string(),
            succinctly::jq::eval_generic::KeyMeta::new(None, false, "single").unwrap(),
        );
        keys.insert(
            "a".to_string(),
            succinctly::jq::eval_generic::KeyMeta::new(None, false, "double").unwrap(),
        );
        let tree = CommentTree::object(NodeMeta::empty(), fields, keys);
        let value = OwnedValue::Object(
            IndexMap::from([
                ("on".to_string(), OwnedValue::Int(1)),
                ("a".to_string(), OwnedValue::Int(2)),
                ("n".to_string(), OwnedValue::Int(3)),
            ])
            .into(),
        );
        let stripped = strip_presentation_style(&value, &tree);
        assert_eq!(stripped.key_style("on"), "single");
        assert_eq!(stripped.key_style("a"), KEY_STYLE_STRING);
        assert_eq!(stripped.key_style("n"), "");
    }

    /// #1017: `strip_presentation_style` had no guard, reachable on a
    /// `CommentTree` built up alongside a computed value with no live
    /// document cursor behind it.
    #[test]
    fn strip_presentation_style_panics_past_nesting_depth_limit_1017() {
        use succinctly::jq::MAX_VALUE_TREE_DEPTH;

        let under = linear_comment_tree_nest(MAX_VALUE_TREE_DEPTH - 1);
        let _ = strip_presentation_style(&OwnedValue::Null, &under);

        let over = linear_comment_tree_nest(MAX_VALUE_TREE_DEPTH);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            strip_presentation_style(&OwnedValue::Null, &over)
        }));
        assert!(
            result.is_err(),
            "strip_presentation_style should panic at MAX_VALUE_TREE_DEPTH"
        );
    }

    // -- #870: write-path resolution -------------------------------------
    //
    // `collect_write_targets` is only ever *called* behind
    // `is_alias_sensitive_assign`, so several of its arms cannot be reached
    // from a CLI filter string even though every one of them is load-bearing
    // if that gate ever widens. Exercised directly here, in the same spirit
    // as the `emit_yaml_value` flow-style test above.

    fn assign(path: Expr) -> Expr {
        Expr::Assign {
            path: Box::new(path),
            value: Box::new(Expr::Identity),
        }
    }

    fn targets_of(expr: &Expr) -> Option<Vec<(Vec<PathStep>, WriteKind)>> {
        collect_write_targets(expr, None)
            .map(|ts| ts.into_iter().map(|t| (t.path, t.kind)).collect())
    }

    /// A leading `.` contributes no step: `.` is the node you are already
    /// at, so `. = x` targets the root and `.a` is one step, not two.
    #[test]
    fn collect_write_targets_identity_path_is_the_root_870() {
        assert_eq!(
            targets_of(&assign(Expr::Identity)),
            Some(vec![(vec![], WriteKind::Set)])
        );
        assert_eq!(
            targets_of(&assign(Expr::Pipe(
                vec![Expr::Identity, Expr::Field("a".into()),].into()
            ))),
            Some(vec![(vec![PathStep::Key("a".into())], WriteKind::Set)])
        );
    }

    /// `Paren`/`Optional` are transparent on both sides: around the whole
    /// write (`(.a = 1)?`) and around the path itself (`(.a)? = 1`).
    #[test]
    fn collect_write_targets_unwraps_paren_and_optional_870() {
        let a = || PathStep::Key("a".into());
        for path in [
            Expr::Paren(Box::new(Expr::Field("a".into()))),
            Expr::Optional(Box::new(Expr::Field("a".into()))),
        ] {
            assert_eq!(
                targets_of(&assign(path)),
                Some(vec![(vec![a()], WriteKind::Set)])
            );
        }
        for wrap in [
            Expr::Paren(Box::new(assign(Expr::Field("a".into())))),
            Expr::Optional(Box::new(assign(Expr::Field("a".into())))),
        ] {
            assert_eq!(targets_of(&wrap), Some(vec![(vec![a()], WriteKind::Set)]));
        }
        // ...including a parenthesised `del` path, which reaches `push`'s
        // own `Paren` arm rather than `static_path_steps`'.
        assert_eq!(
            targets_of(&Expr::Builtin(Builtin::Del(Box::new(Expr::Paren(
                Box::new(Expr::Field("a".into()))
            ))))),
            Some(vec![(vec![a()], WriteKind::Del)])
        );
    }

    /// The pass-through stages `is_alias_sensitive_assign` allows alongside
    /// a write contribute no target of their own, and must not make the
    /// whole pipe unresolvable.
    #[test]
    fn collect_write_targets_pass_through_stages_contribute_nothing_870() {
        for stage in [
            Expr::Identity,
            Expr::Builtin(Builtin::Empty),
            Expr::Builtin(Builtin::Debug),
            Expr::Builtin(Builtin::Select(Box::new(Expr::Identity))),
        ] {
            assert_eq!(
                targets_of(&Expr::Pipe(
                    vec![assign(Expr::Field("a".into())), stage].into()
                )),
                Some(vec![(vec![PathStep::Key("a".into())], WriteKind::Set)])
            );
        }
    }

    /// A generator is accepted on a `del`'s left, where it means "remove
    /// each of these", and rejected on an assignment's, where it is not
    /// valid syntax to begin with — accepting it there would invent a write
    /// the evaluator never performs.
    #[test]
    fn collect_write_targets_comma_is_del_only_870() {
        let branches = vec![
            Expr::Index { idx: 0, key: None },
            Expr::Index { idx: 2, key: None },
        ];
        assert_eq!(
            targets_of(&Expr::Builtin(Builtin::Del(Box::new(Expr::Comma(
                branches.clone()
            ))))),
            Some(vec![
                (vec![PathStep::Index(0)], WriteKind::Del),
                (vec![PathStep::Index(2)], WriteKind::Del),
            ])
        );
        assert_eq!(targets_of(&assign(Expr::Comma(branches))), None);
    }

    /// Anything whose resolved path depends on the document — a computed
    /// key, an iterate, a slice — makes the whole expression unresolvable,
    /// so reconciliation falls back to the positional walk rather than
    /// acting on a path it only guessed at.
    #[test]
    fn collect_write_targets_rejects_non_static_paths_870() {
        for path in [
            Expr::IndexExpr {
                target: Box::new(Expr::Field("arr".into())),
                key: Box::new(Expr::Field("i".into())),
            },
            Expr::Iterate,
            Expr::Slice {
                start: None,
                end: None,
                start_key: None,
                end_key: None,
            },
        ] {
            assert_eq!(targets_of(&assign(path)), None);
        }
        // A stage that is neither a write nor a pass-through is rejected
        // whole, even though `is_alias_sensitive_assign` would not let one
        // reach here today.
        assert_eq!(targets_of(&Expr::Field("a".into())), None);
    }

    /// #7236: `.[]` is a path step only for a write of a closed literal, which builds the node each
    /// member is replaced by. A write that reads the node (`.[] |= .`, a compound assign) has no such
    /// step, nor has a `del`; a `del` of an index beside one is kept (the step names no slot to
    /// renumber).
    #[test]
    fn collect_write_targets_reads_each_only_for_a_literal_write_7236() {
        let one = || Expr::Literal(succinctly::jq::Literal::Int(1));
        let literal = || Expr::Array(Box::new(one()));
        let each_of = |path: Vec<Expr>| Expr::Pipe(path.into());
        let update = |path: Expr, filter: Expr| Expr::Update {
            path: Box::new(path),
            filter: Box::new(filter),
        };
        let set = vec![(vec![PathStep::Each], WriteKind::Set)];

        assert_eq!(targets_of(&update(Expr::Iterate, literal())), Some(set));
        assert_eq!(
            targets_of(&Expr::Assign {
                path: Box::new(each_of(vec![Expr::Field("a".into()), Expr::Iterate])),
                value: Box::new(literal()),
            }),
            Some(vec![(
                vec![PathStep::Key("a".into()), PathStep::Each],
                WriteKind::Set
            )])
        );
        // The body reads the node, the operator reads it, or the write is a `del`.
        assert_eq!(targets_of(&update(Expr::Iterate, Expr::Identity)), None);
        assert_eq!(
            targets_of(&Expr::CompoundAssign {
                path: Box::new(Expr::Iterate),
                op: AssignOp::Add,
                value: Box::new(literal()),
            }),
            None
        );
        assert_eq!(
            targets_of(&Expr::Builtin(Builtin::Del(Box::new(Expr::Iterate)))),
            None
        );
        // Another write beside it is kept, a `del` too.
        let other = update(Expr::Field("b".into()), literal());
        assert_eq!(
            targets_of(&Expr::Pipe(
                vec![other, update(Expr::Iterate, literal())].into()
            )),
            Some(vec![
                (vec![PathStep::Key("b".into())], WriteKind::Set),
                (vec![PathStep::Each], WriteKind::Set),
            ])
        );
        let del = Expr::Builtin(Builtin::Del(Box::new(Expr::Index { idx: 0, key: None })));
        assert_eq!(
            targets_of(&Expr::Pipe(
                vec![del, update(Expr::Iterate, literal())].into()
            )),
            Some(vec![
                (vec![PathStep::Index(0)], WriteKind::Del),
                (vec![PathStep::Each], WriteKind::Set),
            ])
        );
    }

    /// #7236: a literal piped through stages that only pass it on is closed (`[1] | .`, `[1] | debug`),
    /// and one piped through anything else, or no stage at all, is not. A chain stage's static path
    /// has no `.[]` step, so one is not written through.
    #[test]
    fn a_literal_through_identity_stages_is_closed_7236() {
        let lit = || Expr::Array(Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))));
        let pipe = |stages: Vec<Expr>| Expr::Pipe(stages.into());
        assert!(is_closed_literal(&pipe(vec![lit(), Expr::Identity])));
        assert!(is_closed_literal(&pipe(vec![
            lit(),
            Expr::Paren(Box::new(Expr::Identity)),
            Expr::Builtin(Builtin::Debug)
        ])));
        assert!(!is_closed_literal(&pipe(vec![
            lit(),
            Expr::Builtin(Builtin::Length)
        ])));
        assert!(!is_closed_literal(&pipe(vec![Expr::Identity, lit()])));
        assert!(!is_closed_literal(&pipe(vec![])));

        let mut node = OwnedValue::Array(vec![OwnedValue::Int(1)].into());
        assert_eq!(
            set_owned_at(&mut node, &[PathStep::Each], OwnedValue::Int(2)),
            None
        );
    }

    fn setpath(path: Expr, value: Expr) -> Expr {
        Expr::Builtin(Builtin::SetPath(Box::new(path), Box::new(value)))
    }

    fn delpaths(paths: Expr) -> Expr {
        Expr::Builtin(Builtin::DelPaths(Box::new(paths)))
    }

    fn array_of(items: Vec<Expr>) -> Expr {
        match <[Expr; 1]>::try_from(items) {
            Ok([single]) => Expr::Array(Box::new(single)),
            Err(items) => Expr::Array(Box::new(Expr::Comma(items))),
        }
    }

    fn str_lit(s: &str) -> Expr {
        Expr::Literal(Literal::String(s.into()))
    }

    /// `setpath`/`delpaths` name their path as an array literal of string
    /// and integer keys (`literal_path_steps`); anything else -- a path
    /// that isn't an array literal at all, a `delpaths` list that doesn't
    /// hold exactly one path, or a path array containing something other
    /// than a string/integer key -- makes the whole write unresolvable,
    /// same as a computed bracket key does for `static_path_steps`.
    #[test]
    fn literal_path_steps_rejects_non_array_and_odd_items_870() {
        // Not an array literal at all.
        assert_eq!(targets_of(&setpath(Expr::Identity, Expr::Identity)), None);
        assert_eq!(targets_of(&delpaths(Expr::Identity)), None);
        // `delpaths`' own list holds a path that isn't an array literal.
        assert_eq!(targets_of(&delpaths(array_of(vec![Expr::Identity]))), None);
        // `delpaths` accepts only exactly one path per call.
        assert_eq!(
            targets_of(&delpaths(array_of(vec![
                array_of(vec![str_lit("a")]),
                array_of(vec![str_lit("b")]),
            ]))),
            None
        );
        // A path item that is neither a string nor an integer key.
        assert_eq!(
            targets_of(&setpath(
                array_of(vec![str_lit("a"), Expr::Literal(Literal::Bool(true))]),
                Expr::Identity,
            )),
            None
        );
    }

    /// A plain `Literal::Int` path item -- reachable from a leading-zero
    /// negative integer like `-01`, which fails JSON's number grammar and
    /// so bypasses `NumberLiteral` (see `parse_number_literal`) -- names an
    /// index exactly like the ordinary `NumberLiteral` spelling does.
    #[test]
    fn literal_path_steps_accepts_bare_int_literal_870() {
        assert_eq!(
            targets_of(&setpath(
                array_of(vec![str_lit("a"), Expr::Literal(Literal::Int(-1))]),
                Expr::Identity,
            )),
            Some(vec![(
                vec![PathStep::Key("a".into()), PathStep::Index(-1)],
                WriteKind::Set
            )])
        );
    }

    /// A `NumberLiteral` path item names an index only when its spelling
    /// parses as a plain integer; a fractional spelling (`["a", 1.5]`, the
    /// form a `setpath` path array can hold even though it never denotes a
    /// real array slot) makes the whole path non-static instead of
    /// truncating or otherwise guessing at an index.
    #[test]
    fn literal_path_steps_number_literal_int_ok_and_float_err_870() {
        assert_eq!(
            targets_of(&setpath(
                array_of(vec![
                    str_lit("a"),
                    Expr::Literal(Literal::NumberLiteral(NumberRepr::Int(5), "5".into())),
                ]),
                Expr::Identity,
            )),
            Some(vec![(
                vec![PathStep::Key("a".into()), PathStep::Index(5)],
                WriteKind::Set
            )])
        );
        assert_eq!(
            targets_of(&setpath(
                array_of(vec![
                    str_lit("a"),
                    Expr::Literal(Literal::NumberLiteral(NumberRepr::Float(1.5), "1.5".into())),
                ]),
                Expr::Identity,
            )),
            None
        );
    }

    /// A negative index resolves from the end, and an out-of-range one
    /// resolves to nothing rather than wrapping or clamping.
    #[test]
    fn resolve_index_handles_negatives_and_bounds_870() {
        assert_eq!(resolve_index(0, 3), Some(0));
        assert_eq!(resolve_index(2, 3), Some(2));
        assert_eq!(resolve_index(3, 3), None);
        assert_eq!(resolve_index(-1, 3), Some(2));
        assert_eq!(resolve_index(-3, 3), Some(0));
        assert_eq!(resolve_index(-4, 3), None);
        assert_eq!(resolve_index(0, 0), None);
    }

    /// The `del` remap only applies when the array that actually came out is
    /// the shape it predicts. Here it is not — one element was removed but
    /// two arrived — so `array_sources` falls back to positional rather than
    /// remapping against a model already shown wrong.
    #[test]
    fn array_sources_del_remap_falls_back_on_unexpected_length_870() {
        let pristine = [OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3)];
        let result = [OwnedValue::Int(2), OwnedValue::Int(3), OwnedValue::Int(9)];
        let steps = [PathStep::Index(0)];
        let targets = [(&steps[..], WriteKind::Del, false, false, false)];
        assert_eq!(
            array_sources(&pristine, &result, &targets),
            vec![Some(0), Some(1), Some(2)]
        );
    }

    /// The alignment hash has to agree with `OwnedValue`'s own *jq value*
    /// equality, not with structural equality: any pair that compares equal
    /// must land in the same bucket, or [`align_by_value`] silently fails
    /// to match them. These are the three ways that can go wrong.
    #[test]
    fn owned_value_align_hash_agrees_with_value_equality_870() {
        let equal_pairs = [
            // Numbers compare across all three variants by f64 value.
            (OwnedValue::Int(1), OwnedValue::Float(1.0)),
            (
                OwnedValue::Int(1),
                OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()),
            ),
            (
                OwnedValue::Float(1.0),
                OwnedValue::NumberLiteral(NumberRepr::Float(1.0), "1.0".into()),
            ),
            // `-0.0 == 0.0`, with different bit patterns.
            (OwnedValue::Float(-0.0), OwnedValue::Float(0.0)),
            (OwnedValue::Int(0), OwnedValue::Float(-0.0)),
            // Null and Bool, whose only requirement is that they hash as
            // themselves.
            (OwnedValue::Null, OwnedValue::Null),
            (OwnedValue::Bool(true), OwnedValue::Bool(true)),
            // Object equality is order-independent.
            (
                OwnedValue::Object(
                    IndexMap::from_iter([
                        ("a".to_string(), OwnedValue::Int(1)),
                        ("b".to_string(), OwnedValue::Int(2)),
                    ])
                    .into(),
                ),
                OwnedValue::Object(
                    IndexMap::from_iter([
                        ("b".to_string(), OwnedValue::Int(2)),
                        ("a".to_string(), OwnedValue::Int(1)),
                    ])
                    .into(),
                ),
            ),
            // ...including nested, and mixing the number rule in.
            (
                OwnedValue::Array(
                    vec![OwnedValue::Object(
                        IndexMap::from_iter([("n".to_string(), OwnedValue::Int(2))]).into(),
                    )]
                    .into(),
                ),
                OwnedValue::Array(
                    vec![OwnedValue::Object(
                        IndexMap::from_iter([("n".to_string(), OwnedValue::Float(2.0))]).into(),
                    )]
                    .into(),
                ),
            ),
        ];
        for (a, b) in equal_pairs {
            assert_eq!(a, b, "test premise: {a:?} should equal {b:?}");
            assert_eq!(
                owned_value_align_hash(&a),
                owned_value_align_hash(&b),
                "equal values must hash equal: {a:?} vs {b:?}"
            );
        }
    }

    /// Values that differ only by *position* inside a container must not
    /// collide, or the alignment stops distinguishing arrays it should.
    /// (Unequal values are allowed to collide — `align_by_value` confirms
    /// every candidate with `==` — this just checks the hash is not
    /// uselessly coarse.)
    #[test]
    fn owned_value_align_hash_distinguishes_array_order_870() {
        let a = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
        let b = OwnedValue::array_from(vec![OwnedValue::Int(2), OwnedValue::Int(1)]);
        assert_ne!(a, b);
        assert_ne!(owned_value_align_hash(&a), owned_value_align_hash(&b));

        // `null`, `false` and `0` are three different values, and a hash
        // that ran them together would make the alignment pair them up.
        let distinct = [
            OwnedValue::Null,
            OwnedValue::Bool(false),
            OwnedValue::Bool(true),
            OwnedValue::Int(0),
            OwnedValue::String(String::new().into()),
        ];
        let hashes: Vec<u64> = distinct.iter().map(owned_value_align_hash).collect();
        for i in 0..hashes.len() {
            for j in (i + 1)..hashes.len() {
                assert_ne!(
                    hashes[i], hashes[j],
                    "{:?} and {:?} must not share a bucket",
                    distinct[i], distinct[j]
                );
            }
        }
    }

    /// NaN equals nothing, itself included, so it can never be matched —
    /// whatever it hashes to, the `==` confirmation rejects it.
    #[test]
    fn align_by_value_never_matches_nan_870() {
        let nan = [OwnedValue::Float(f64::NAN)];
        assert_eq!(align_by_value(&nan, &nan), vec![None]);
    }

    /// Each pristine element is claimed at most once, so a result with more
    /// copies of a value than the document had leaves the extras unmatched.
    #[test]
    fn align_by_value_claims_each_element_once_870() {
        let pristine = [OwnedValue::Int(7), OwnedValue::Int(8)];
        let result = [
            OwnedValue::Int(8),
            OwnedValue::Int(7),
            OwnedValue::Int(7),
            OwnedValue::Int(9),
        ];
        assert_eq!(
            align_by_value(&pristine, &result),
            vec![Some(1), Some(0), None, None]
        );
    }

    /// Only `=` and `|=` with a closed-literal right side can carry a provably constructed
    /// value. The compound assigns always read the node already there.
    #[test]
    fn collect_write_targets_marks_closed_literal_writes_fresh_870() {
        let lit = || Expr::Literal(succinctly::jq::Literal::Int(1));
        let fresh_of = |e: &Expr| collect_write_targets(e, None).map(|ts| ts[0].fresh);

        assert_eq!(
            fresh_of(&Expr::Assign {
                path: Box::new(Expr::Field("a".into())),
                value: Box::new(Expr::Array(Box::new(lit()))),
            }),
            Some(true)
        );
        // References the document, so nothing about it is provably fresh.
        assert_eq!(
            fresh_of(&Expr::Assign {
                path: Box::new(Expr::Field("a".into())),
                value: Box::new(Expr::Field("b".into())),
            }),
            Some(false)
        );
        // `|=` is the same write as `=` when its filter is a closed literal (#4113), and reads
        // the node already there otherwise.
        assert_eq!(
            fresh_of(&Expr::Update {
                path: Box::new(Expr::Field("a".into())),
                filter: Box::new(Expr::Array(Box::new(lit()))),
            }),
            Some(true)
        );
        assert_eq!(
            fresh_of(&Expr::Update {
                path: Box::new(Expr::Field("a".into())),
                filter: Box::new(Expr::Field("b".into())),
            }),
            Some(false)
        );

        // A computed object key is closed only when the key expression is:
        // `{(1): 2}` builds everything itself, `{(.k): 2}` does not.
        let object_with_key = |key: Expr| Expr::Assign {
            path: Box::new(Expr::Field("a".into())),
            value: Box::new(Expr::Object(vec![succinctly::jq::ObjectEntry {
                key: ObjectKey::Expr(Box::new(key)),
                value: lit(),
            }])),
        };
        assert_eq!(fresh_of(&object_with_key(lit())), Some(true));
        assert_eq!(
            fresh_of(&object_with_key(Expr::Field("k".into()))),
            Some(false)
        );
    }

    /// A `del` at an array index renumbers slots for every other write that
    /// reaches into the same array (#2512), so each target is put in the
    /// coordinates the reconcile reads it in: a `del`'s own index in the
    /// pristine array, every other step in the result.
    #[test]
    fn collect_write_targets_orders_a_del_that_renumbers_another_write_2512() {
        let del = |e: Expr| Expr::Builtin(Builtin::Del(Box::new(e)));
        let arr_idx = |i: i64| {
            Expr::Pipe(vec![Expr::Field("arr".into()), Expr::Index { idx: i, key: None }].into())
        };
        let arr_idx_key = |i: i64| {
            Expr::Pipe(
                vec![
                    Expr::Field("arr".into()),
                    Expr::Index { idx: i, key: None },
                    Expr::Field("k".into()),
                ]
                .into(),
            )
        };
        let set = |p: Expr| Expr::Assign {
            path: Box::new(p),
            value: Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))),
        };
        let pipe = |stages: Vec<Expr>| Expr::Pipe(stages.into());
        let arr = || PathStep::Key("arr".into());
        let at = |i: i64| vec![arr(), PathStep::Index(i)];
        let at_k = |i: i64| vec![arr(), PathStep::Index(i), PathStep::Key("k".into())];

        // A write before the del reads its index before the renumbering: the
        // node `.arr[1]` named is `.arr[0]` in the result.
        assert_eq!(
            targets_of(&pipe(vec![set(arr_idx(1)), del(arr_idx(0))])),
            Some(vec![(at(0), WriteKind::Set), (at(0), WriteKind::Del)])
        );
        // A write after the del already reads the renumbered array; the del's
        // own index is the pristine one either way.
        assert_eq!(
            targets_of(&pipe(vec![del(arr_idx(0)), set(arr_idx(1))])),
            Some(vec![(at(0), WriteKind::Del), (at(1), WriteKind::Set)])
        );
        // The same, one level further in.
        assert_eq!(
            targets_of(&pipe(vec![set(arr_idx_key(2)), del(arr_idx(0))])),
            Some(vec![(at_k(1), WriteKind::Set), (at(0), WriteKind::Del)])
        );
        // Two `del`s in sequence: the second reads the array the first left.
        assert_eq!(
            targets_of(&pipe(vec![del(arr_idx(0)), del(arr_idx(0))])),
            Some(vec![(at(0), WriteKind::Del), (at(1), WriteKind::Del)])
        );
        assert_eq!(
            targets_of(&pipe(vec![del(arr_idx(2)), del(arr_idx(0))])),
            Some(vec![(at(2), WriteKind::Del), (at(0), WriteKind::Del)])
        );
        // A write to a node a later `del` removes leaves nothing to reconcile.
        assert_eq!(
            targets_of(&pipe(vec![set(arr_idx(1)), del(arr_idx(1))])),
            Some(vec![(at(1), WriteKind::Del)])
        );
        assert_eq!(
            targets_of(&pipe(vec![del(arr_idx_key(0)), del(arr_idx(0))])),
            Some(vec![(at(0), WriteKind::Del)])
        );
        // Two deletions of one array in one stage still act together.
        assert_eq!(
            targets_of(&del(Expr::Comma(vec![arr_idx(0), arr_idx(2)]))),
            Some(vec![(at(0), WriteKind::Del), (at(2), WriteKind::Del)])
        );
        // A write elsewhere is unaffected by the renumbering.
        assert_eq!(
            targets_of(&pipe(vec![del(arr_idx(0)), set(Expr::Field("n".into()))])),
            Some(vec![
                (at(0), WriteKind::Del),
                (vec![PathStep::Key("n".into())], WriteKind::Set)
            ])
        );
    }

    /// What a negative index names depends on a length the walk does not
    /// know, and a stage whose `del`s renumber each other's arrays is not one
    /// the walk resolves either: both stay declined (#2512).
    #[test]
    fn collect_write_targets_declines_what_it_cannot_order_2512() {
        let del = |e: Expr| Expr::Builtin(Builtin::Del(Box::new(e)));
        let arr_idx = |i: i64| {
            Expr::Pipe(vec![Expr::Field("arr".into()), Expr::Index { idx: i, key: None }].into())
        };
        let arr_idx_key = |i: i64| {
            Expr::Pipe(
                vec![
                    Expr::Field("arr".into()),
                    Expr::Index { idx: i, key: None },
                    Expr::Field("k".into()),
                ]
                .into(),
            )
        };
        let set = |p: Expr| Expr::Assign {
            path: Box::new(p),
            value: Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))),
        };
        let pipe = |stages: Vec<Expr>| Expr::Pipe(stages.into());

        // A negative `del` index, and a negative index a later `del` renumbers.
        assert!(targets_of(&pipe(vec![set(arr_idx(1)), del(arr_idx(-1))])).is_none());
        assert!(targets_of(&pipe(vec![set(arr_idx(-1)), del(arr_idx(0))])).is_none());
        // A negative index after the last `del` is read against the result, as it is written.
        assert_eq!(
            targets_of(&pipe(vec![del(arr_idx(0)), set(arr_idx(-1))])),
            Some(vec![
                (
                    vec![PathStep::Key("arr".into()), PathStep::Index(0)],
                    WriteKind::Del
                ),
                (
                    vec![PathStep::Key("arr".into()), PathStep::Index(-1)],
                    WriteKind::Set
                )
            ])
        );
        // ...but a negative `del` of an array nothing else enters is moot, and the rest is resolved.
        let other = |i: i64| {
            Expr::Pipe(vec![Expr::Field("b".into()), Expr::Index { idx: i, key: None }].into())
        };
        assert!(targets_of(&pipe(vec![del(arr_idx(-1)), del(other(0)), set(other(1))])).is_some());
        // One `del` of a single stage writing into an array another removes a slot of.
        assert!(targets_of(&del(Expr::Comma(vec![arr_idx(0), arr_idx_key(1)]))).is_none());
    }

    /// `collect_write_targets` must follow exactly the wrappers
    /// `jq::is_alias_sensitive_assign` follows (#2091). When the gate
    /// accepted a wrapped write while this walk declined it,
    /// `write_targets` came back empty and `reconcile_presentation` silently
    /// fell back to the positional lockstep -- attributing #870's comments to
    /// the wrong nodes, which `-i` then wrote to disk.
    ///
    /// The two live in different crates now (#1351 moved the gate into the
    /// library), which is exactly why this agreement needs a test rather than
    /// proximity.
    #[test]
    fn collect_write_targets_follows_the_same_wrappers_2091() {
        let del_arr0 = || {
            Expr::Builtin(Builtin::Del(Box::new(Expr::Pipe(
                vec![Expr::Field("arr".into()), Expr::Index { idx: 0, key: None }].into(),
            ))))
        };
        let expected = Some(vec![(
            vec![PathStep::Key("arr".into()), PathStep::Index(0)],
            WriteKind::Del,
        )]);
        let of = |e: &Expr| {
            collect_write_targets(e, None)
                .map(|ts| ts.into_iter().map(|t| (t.path, t.kind)).collect::<Vec<_>>())
        };
        let bound_call = |body: Expr, args: Vec<Expr>| Expr::DefCall {
            def: std::rc::Rc::new(succinctly::jq::FuncDefData::new(
                "f".into(),
                if args.is_empty() {
                    Vec::new()
                } else {
                    vec![succinctly::jq::Param::Bare("v".to_string())]
                },
                body,
            )),
            args,
            frames: 0,
            bound: succinctly::jq::BoundBody::default(),
        };

        for wrapped in [
            del_arr0(),
            Expr::shared(del_arr0()),
            Expr::As {
                expr: Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))),
                var: "v".into(),
                body: Box::new(del_arr0()),
            },
            bound_call(del_arr0(), Vec::new()),
            Expr::FuncDef {
                name: "f".into(),
                params: Vec::new(),
                body: Box::new(del_arr0()),
                then: Box::new(Expr::FuncCall {
                    name: "f".into(),
                    args: Vec::new(),
                    builtin_fallback: None,
                }),
                bound: succinctly::jq::FuncDefBound::default(),
            },
        ] {
            assert_eq!(of(&wrapped), expected, "{wrapped:?}");
            // ...and the gate must accept every one of them, or the two have
            // drifted in the other direction.
            assert!(
                succinctly::jq::is_alias_sensitive_assign(&wrapped),
                "gate declined what the target walk accepted: {wrapped:?}"
            );
        }

        // Both must also *refuse* the same expressions, not merely accept the
        // same ones.
        for refused in [
            bound_call(
                del_arr0(),
                vec![Expr::Literal(succinctly::jq::Literal::Int(1))],
            ),
            Expr::FuncDef {
                name: "f".into(),
                params: Vec::new(),
                body: Box::new(Expr::FuncCall {
                    name: "f".into(),
                    args: Vec::new(),
                    builtin_fallback: None,
                }),
                then: Box::new(Expr::FuncCall {
                    name: "f".into(),
                    args: Vec::new(),
                    builtin_fallback: None,
                }),
                bound: succinctly::jq::FuncDefBound::default(),
            },
        ] {
            assert_eq!(of(&refused), None, "{refused:?}");
            assert!(!succinctly::jq::is_alias_sensitive_assign(&refused));
        }
    }

    /// #3601: a key the source quoted is written as it was, a key whose quoting
    /// `-P` stripped is still a string, and every other key takes the old path.
    #[test]
    fn yaml_quote_key_honors_the_source_style_3601() {
        // Quoted keys keep their quoting, including one that would otherwise read
        // back as another type.
        assert_eq!(yaml_quote_key("a", "double", false, false), "\"a\"");
        assert_eq!(yaml_quote_key("1", "double", false, false), "\"1\"");
        assert_eq!(yaml_quote_key("b c", "single", false, false), "'b c'");
        assert_eq!(yaml_quote_key("it's", "single", true, false), "'it''s'");
        // A single-quoted style cannot hold a control character, so it falls back.
        assert_eq!(
            yaml_quote_key("a\tb", "single", false, false),
            yaml_quote_key("a\tb", "", false, false)
        );
        // `-P`: plain where plain reads back as a string, quoted where it would not,
        // even for a YAML key (a plain `1` there is an integer).
        assert_eq!(yaml_quote_key("a", KEY_STYLE_STRING, false, false), "a");
        assert_eq!(yaml_quote_key("1", KEY_STYLE_STRING, false, false), "\"1\"");
        assert_eq!(
            yaml_quote_key("true", KEY_STYLE_STRING, true, false),
            "\"true\""
        );
        // The `-P` string key that the encoder declines (a line break) falls through
        // to the heuristic, as an unstyled key does.
        assert_eq!(
            yaml_quote_key("a\nb", KEY_STYLE_STRING, false, false),
            yaml_quote_key("a\nb", "", false, false)
        );
        // No style: a YAML key spelled like a number is a typed key and stays bare.
        assert_eq!(yaml_quote_key("1", "", false, false), "1");
        assert_eq!(yaml_quote_key("1", "", false, true), "\"1\"");
    }

    /// Run `filter` over `yaml` through the production metadata-write path and render the
    /// single result with the DOM emitter, comments included.
    fn render_with_comments(yaml: &str, filter: &str) -> String {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let results = eval_yaml_with_comments(yaml.as_bytes(), &expr);
        assert_eq!(results.len(), 1, "{filter}");
        let config = OutputConfig {
            output_format: OutputFormat::Yaml,
            compact: false,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: "  ".to_string(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
        };
        let (value, comments) = &results[0];
        // The whole-document writer: it is what prints the root's own head and foot lines.
        let mut out = Vec::new();
        output_value(&mut out, value, comments, &config, None).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// #5058: the DOM route (a write) keeps go-yaml's `,` before the `}` of a non-empty flow mapping
    /// that owns a foot comment, as the streaming route does; the output's root does not get one
    /// (its foot is the document's), nor an empty mapping. Captured against yq v4.53.3.
    #[test]
    fn flow_mapping_that_owns_a_foot_keeps_a_trailing_comma_on_a_write_5058() {
        for (yaml, filter, want) in [
            (
                "k:\n  - { a: 1 }\n  # c\n",
                ".k[0].a = 2",
                "k:\n  - {a: 2,}\n  # c",
            ),
            (
                "k:\n  - { a: 1 }\n  # c\n",
                ".k += [3]",
                "k:\n  - {a: 1,}\n  # c\n\n  - 3",
            ),
            ("k:\n  - {}\n  # c\n", ".z = 1", "k:\n  - {}\n  # c\nz: 1"),
            (
                "k:\n  b: { x: 1 }\n  # c\n",
                ".z = 1",
                "k:\n  b: {x: 1}\n  # c\nz: 1",
            ),
            (
                "a:\n  - b: { x: 1 }\n    # c\n",
                ".z = 1",
                "a:\n  - b: {x: 1}\n    # c\nz: 1",
            ),
            ("{ a: 1 }\n# c\n", ".b = 2", "{a: 1, b: 2}\n# c"),
        ] {
            assert_eq!(
                render_with_comments(yaml, filter).trim_end(),
                want,
                "{yaml:?} {filter}"
            );
        }
        assert_eq!(
            with_foot_trailing_comma("{a: 1}".to_string(), true),
            "{a: 1,}"
        );
        assert_eq!(
            with_foot_trailing_comma("{a: 1}".to_string(), false),
            "{a: 1}"
        );
        assert_eq!(
            with_foot_trailing_comma("{a: 1, # c\n}".to_string(), true),
            "{a: 1, # c\n}"
        );
    }

    /// #2796: `...` visits the mapping keys too, so its clearing writes reach what yq keeps on
    /// the key node (the lines above `b:`, the comment after a key whose value starts on the
    /// next line) and the sequence items' own lines, in every spelling of the slot.
    #[test]
    fn dots_clearing_reaches_key_nodes_2796() {
        let yaml = "a: 1 # line\n# mid\nb:\n  # inner\n  c: 2 # lc\ne: # key line\n  - x\n";
        for (filter, want) in [
            ("... comments = \"\"", "a: 1\nb:\n  c: 2\ne:\n  - x"),
            (
                "... head_comment = \"\"",
                "a: 1 # line\nb:\n  c: 2 # lc\ne: # key line\n  - x",
            ),
            (
                "... line_comment = \"\"",
                "a: 1\n# mid\nb:\n  # inner\n  c: 2\ne:\n  - x",
            ),
            // `|=` binds `.` to the key's own text, which a clearing write ignores.
            ("... comments |= \"\"", "a: 1\nb:\n  c: 2\ne:\n  - x"),
        ] {
            assert_eq!(
                render_with_comments(yaml, filter).trim_end(),
                want,
                "{filter}"
            );
        }
    }

    /// #2796: a value node clears its line comment but keeps the lines above a mapping value,
    /// which belong to its key; a sequence item and the root own theirs.
    #[test]
    fn value_clearing_keeps_a_mapping_values_key_lines_2796() {
        let map = "a: 1 # line\n# mid\nb: 2\n";
        assert_eq!(
            render_with_comments(map, ".a comments = \"\"").trim_end(),
            "a: 1\n# mid\nb: 2"
        );
        assert_eq!(
            render_with_comments(map, ".b head_comment = \"\"").trim_end(),
            "a: 1 # line\n# mid\nb: 2"
        );
        let seq = "# h\n- x # one\n# n\n- y\n";
        assert_eq!(
            render_with_comments(seq, ".. head_comment = \"\"").trim_end(),
            "- x # one\n- y"
        );
    }

    /// #2796: a metadata write is resolved once, against the first document, so a filter that
    /// asks which document or file it is on is refused instead of silently writing nothing for
    /// the others; one that does not is unaffected.
    #[test]
    fn metadata_write_depending_on_the_document_index_is_refused_2796() {
        let yaml = b"a: 1\n";
        for filter in [
            "select(di == 1) | .a comments = \"\"",
            ".a comments = (fi | tostring)",
            // #2705: a write under an `as` binding is held to the same rule, wherever the
            // question sits -- ahead of the binding, in its source, or in the write itself.
            "select(di == 1) | .b as $x | .a line_comment = $x",
            "(di | tostring) as $x | .a line_comment = $x",
            ".b as $x | .a line_comment = (di | tostring)",
            ".b as $x | select(fi == 0) | .a line_comment = $x",
        ] {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            let mut sink = ErrorSink::default();
            let root = OwnedValue::Null;
            assert!(
                resolve_meta_assign_writes(&expr, &root, &mut sink).is_none(),
                "{filter}"
            );
            assert_eq!(sink.report_count(), 1, "{filter}");
        }
        // A `di` after the last write only shapes what is printed, under a binding too.
        for filter in [
            ".a comments = \"\"",
            ".b as $x | .a comments = \"\" | select(di == 0)",
        ] {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            assert!(
                resolve_meta_assign_writes(&expr, &OwnedValue::Null, &mut ErrorSink::default())
                    .is_some(),
                "{filter}"
            );
        }
        let expr = jq::parse_with_mode(".a comments = \"\"", jq::ParserMode::Yq).unwrap();
        assert_eq!(eval_yaml(yaml, &expr).len(), 1);
    }

    /// #2796: `. head_comment = "x"`, `. foot_comment = "x"` and `. comments = "x"` replace the
    /// document root's own lines (the last entry's foot stays where it was), `comments` also
    /// sets the line comment a flow root prints, and a scalar root takes none of it.
    #[test]
    fn root_comment_set_replaces_the_roots_own_lines_2796() {
        let block = "# old\na: 1 # l\n# oldfoot\n";
        for (filter, want) in [
            (". head_comment = \"x\"", "# x\na: 1 # l\n# oldfoot"),
            (
                ". head_comment = \"a\\nb\"",
                "# a\n# b\na: 1 # l\n# oldfoot",
            ),
            // A trailing comment after a line-commented last entry is the root's own foot (yq's
            // parser attaches it there), so the write replaces it.
            (". foot_comment = \"x\"", "# old\na: 1 # l\n# x"),
            (". comments = \"x\"", "# x\na: 1 # l\n# x"),
            // `|=` binds `.` to the root's value and stringifies it.
            (". head_comment |= \"y\"", "# y\na: 1 # l\n# oldfoot"),
        ] {
            assert_eq!(
                render_with_comments(block, filter).trim_end(),
                want,
                "{filter}"
            );
        }
        // After a bare last entry it is that entry's, and stays.
        assert_eq!(
            render_with_comments("# old\na: 1\n# oldfoot\n", ". foot_comment = \"x\"").trim_end(),
            "# old\na: 1\n# oldfoot\n# x"
        );
        assert_eq!(
            render_with_comments("{a: 1}\n", ". comments = \"x\"").trim_end(),
            "# x\n{a: 1} # x\n# x"
        );
        assert_eq!(
            render_with_comments("- 1\n- 2\n", ". foot_comment = \"x\"").trim_end(),
            "- 1\n- 2\n# x"
        );
        // A scalar root is not written.
        assert_eq!(
            render_with_comments("42\n", ". comments = \"x\"").trim_end(),
            "42"
        );
    }

    /// #2796: a head, foot or `comments` write on a route that keeps no comment tree of its own
    /// (several results, a constructed value) is refused instead of printing without it, and a
    /// `di` after the last write does not trip the document-index guard.
    #[test]
    fn comment_writes_on_a_route_without_a_tree_are_refused_2796() {
        for filter in [
            ". head_comment = \"x\", .a",
            "{\"r\": .} | .r head_comment = \"z\"",
            "[. comments = \"\"]",
        ] {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            let mut sink = ErrorSink::default();
            let (groups, _) = evaluate_yaml_direct_filtered(
                b"a: 1\n",
                &expr,
                None,
                &mut sink,
                DirectEvalOptions {
                    need_comments: true,
                    strip_style: false,
                    sort_keys: false,
                    mark_json_sourced: false,
                    stop_at_error: false,
                    after_bom: false,
                },
            )
            .unwrap();
            assert!(groups.into_iter().flatten().next().is_none(), "{filter}");
            assert_eq!(sink.report_count(), 1, "{filter}");
        }
        // Not a comment-keeping route, so nothing to lose.
        let expr = jq::parse_with_mode(". head_comment = \"x\", .a", jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let _ = evaluate_yaml_direct_filtered(
            b"a: 1\n",
            &expr,
            None,
            &mut sink,
            DirectEvalOptions {
                need_comments: false,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
            },
        )
        .unwrap();
        assert_eq!(sink.report_count(), 0);
        // A `di` after the last write shapes only what is printed.
        let expr =
            jq::parse_with_mode(".a line_comment = \"x\" | .b = di", jq::ParserMode::Yq).unwrap();
        assert!(
            resolve_meta_assign_writes(&expr, &OwnedValue::Null, &mut ErrorSink::default())
                .is_some()
        );
    }

    /// #2796: a text written to a scalar mapping value or sequence item lands where go-yaml's
    /// emitter flushes it: a value's head waits for the next key (or trails the last entry), a
    /// foot follows the entry with a blank line unless it is the last, `comments` is both plus
    /// the line comment, and a sequence item's head is above it.
    #[test]
    fn scalar_entry_text_lands_where_the_emitter_flushes_it_2796() {
        let map = "a: 1\nb: 2\nc: 3\n";
        for (filter, want) in [
            (".a head_comment = \"x\"", "a: 1\n# x\nb: 2\nc: 3"),
            (".c head_comment = \"x\"", "a: 1\nb: 2\nc: 3\n# x"),
            (".a foot_comment = \"x\"", "a: 1\n# x\n\nb: 2\nc: 3"),
            (".c foot_comment = \"x\"", "a: 1\nb: 2\nc: 3\n# x"),
            (".a comments = \"x\"", "a: 1 # x\n# x\n\n# x\nb: 2\nc: 3"),
            (".c comments = \"x\"", "a: 1\nb: 2\nc: 3 # x\n# x\n\n# x"),
            (
                ".b foot_comment = \"m\\nn\"",
                "a: 1\nb: 2\n# m\n# n\n\nc: 3",
            ),
        ] {
            assert_eq!(
                render_with_comments(map, filter).trim_end(),
                want,
                "{filter}"
            );
        }
        let nested = "a:\n  b: 1\n  c: 2\ns:\n  - x\n  - y\n";
        for (filter, want) in [
            (
                ".a.c head_comment = \"x\"",
                "a:\n  b: 1\n  c: 2\n  # x\ns:\n  - x\n  - y",
            ),
            (
                ".s[0] head_comment = \"x\"",
                "a:\n  b: 1\n  c: 2\ns:\n  # x\n  - x\n  - y",
            ),
            (
                ".s[0] foot_comment = \"x\"",
                "a:\n  b: 1\n  c: 2\ns:\n  - x\n  # x\n\n  - y",
            ),
            (
                ".s[1] foot_comment = \"x\"",
                "a:\n  b: 1\n  c: 2\ns:\n  - x\n  - y\n  # x",
            ),
        ] {
            assert_eq!(
                render_with_comments(nested, filter).trim_end(),
                want,
                "{filter}"
            );
        }
    }

    /// #2796: what the comment tree cannot place exactly is refused, never merged or dropped:
    /// a node or its successor that already owns head or foot lines, a flow collection, a
    /// container target, and a newline-only text.
    #[test]
    fn scalar_entry_text_refuses_what_it_cannot_place_2796() {
        for (yaml, filter) in [
            ("a: 1\n# own\nb: 2\nc: 3\n", ".a head_comment = \"x\""),
            ("a: 1\n# own\nb: 2\nc: 3\n", ".b foot_comment = \"x\""),
            ("a: 1\n# own\nb: 2\n", ".b head_comment = \"x\""),
            ("a: {b: 1, c: 2}\n", ".a.b head_comment = \"x\""),
            ("a: [1, 2]\n", ".a[0] foot_comment = \"x\""),
            ("a: {b: 1}\nc: 2\n", ".a head_comment = \"x\""),
            ("a: 1\n", ".a head_comment = \"\\n\""),
            // A later stage replaced the scalar with a container, and the write has a foot.
            ("a: 1\n", ".a foot_comment = \"y\" | .a = {\"x\": 1}"),
        ] {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            let mut sink = ErrorSink::default();
            let (groups, _) = evaluate_yaml_direct_filtered(
                yaml.as_bytes(),
                &expr,
                None,
                &mut sink,
                DirectEvalOptions {
                    need_comments: true,
                    strip_style: false,
                    sort_keys: false,
                    mark_json_sourced: false,
                    stop_at_error: false,
                    after_bom: false,
                },
            )
            .unwrap();
            assert!(
                groups.into_iter().flatten().next().is_none(),
                "{filter} on {yaml:?}"
            );
            assert_eq!(sink.report_count(), 1, "{filter} on {yaml:?}");
        }
    }

    /// #2796: `(PATH | key)` addresses the mapping key's own comments: the head above the key
    /// (replacing what was there), the foot below the entry, the line comment on its line.
    #[test]
    fn key_node_text_lands_on_the_keys_own_lines_2796() {
        let map = "a: 1\nb: 2\nc: 3\n";
        for (filter, want) in [
            ("(.b | key) head_comment = \"x\"", "a: 1\n# x\nb: 2\nc: 3"),
            ("(.a | key) foot_comment = \"x\"", "a: 1\n# x\n\nb: 2\nc: 3"),
            ("(.c | key) foot_comment = \"x\"", "a: 1\nb: 2\nc: 3\n# x"),
            ("(.a | key) line_comment = \"x\"", "a: 1 # x\nb: 2\nc: 3"),
            (
                "(.a | key) comments = \"x\"",
                "# x\na: 1 # x\n# x\n\nb: 2\nc: 3",
            ),
            (
                "(.b | key) head_comment = \"m\\nn\"",
                "a: 1\n# m\n# n\nb: 2\nc: 3",
            ),
        ] {
            assert_eq!(
                render_with_comments(map, filter).trim_end(),
                want,
                "{filter}"
            );
        }
        assert_eq!(
            render_with_comments("a: 1\n# mid\nb: 2\n", "(.b | key) head_comment = \"x\"")
                .trim_end(),
            "a: 1\n# x\nb: 2"
        );
        // A key under a sequence item, and clearing through the same target.
        assert_eq!(
            render_with_comments("- a: 1\n  b: 2\n", "(.[0].b | key) head_comment = \"x\"")
                .trim_end(),
            "- a: 1\n  # x\n  b: 2"
        );
        assert_eq!(
            render_with_comments(
                "# top\na: 1 # l\n# mid\nb: 2\n",
                "(.b | key) comments = \"\""
            )
            .trim_end(),
            "# top\na: 1 # l\nb: 2"
        );
    }

    /// #2796: what the key node cannot take exactly is refused: a foot or a line comment already
    /// there, a line comment on a container value, a flow collection, a style or anchor, a
    /// newline-only text, and a key node among value targets (several key nodes are written, #6792).
    #[test]
    fn key_node_text_refuses_what_it_cannot_place_2796() {
        for (yaml, filter) in [
            ("a: 1\n# own\n\nb: 2\n", "(.a | key) foot_comment = \"x\""),
            ("a: 1 # l\nb: 2\n", "(.a | key) line_comment = \"x\""),
            ("a:\n  b: 1\nc: 2\n", "(.a | key) line_comment = \"x\""),
            ("a: {b: 1}\n", "(.a.b | key) head_comment = \"x\""),
            ("a: 1\n", "(.a | key) style = \"double\""),
            ("a: 1\n", "(.a | key) anchor = \"z\""),
            ("a: 1\n", "(.a | key) head_comment = \"\\n\""),
            ("a: 1\nb: 2\n", "((.a | key), .b) head_comment = \"x\""),
        ] {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            let mut sink = ErrorSink::default();
            let (groups, _) = evaluate_yaml_direct_filtered(
                yaml.as_bytes(),
                &expr,
                None,
                &mut sink,
                DirectEvalOptions {
                    need_comments: true,
                    strip_style: false,
                    sort_keys: false,
                    mark_json_sourced: false,
                    stop_at_error: false,
                    after_bom: false,
                },
            )
            .unwrap();
            assert!(
                groups.into_iter().flatten().next().is_none(),
                "{filter} on {yaml:?}"
            );
            assert_eq!(sink.report_count(), 1, "{filter} on {yaml:?}");
        }
    }

    /// #2796: a head written to a non-empty mapping or sequence value prints inside it, above
    /// its first entry at that entry's indent, and above the dash for a sequence item; a head
    /// the first entry owns wins and the write is refused, and a foot, a line comment or any
    /// text on an empty collection is not placed at all.
    #[test]
    fn container_head_lands_above_its_first_entry_2796() {
        let nested = "a:\n  b: 1\n  c: 2\ns:\n  - x\n  - y\n";
        for (filter, want) in [
            (
                ".a head_comment = \"x\"",
                "a:\n  # x\n  b: 1\n  c: 2\ns:\n  - x\n  - y",
            ),
            (
                ".s head_comment = \"x\"",
                "a:\n  b: 1\n  c: 2\ns:\n  # x\n  - x\n  - y",
            ),
        ] {
            assert_eq!(
                render_with_comments(nested, filter).trim_end(),
                want,
                "{filter}"
            );
        }
        assert_eq!(
            render_with_comments("- a: 1\n- b: 2\n", ".[0] head_comment = \"x\"").trim_end(),
            "# x\n- a: 1\n- b: 2"
        );
        // The collection's own key head and the first entry's foot are not in the way: the head
        // goes above the first entry, and the foot stays where it was.
        for (yaml, want) in [
            (
                "s: 1\n# mid\na:\n  b: 1\nz: 2\n",
                "s: 1\n# mid\na:\n  # x\n  b: 1\nz: 2",
            ),
            (
                "a:\n  b: 1\n  # foot\n  c: 2\nz: 2\n",
                "a:\n  # x\n  b: 1\n  # foot\n  c: 2\nz: 2",
            ),
        ] {
            assert_eq!(
                render_with_comments(yaml, ".a head_comment = \"x\"").trim_end(),
                want,
                "{yaml:?}"
            );
        }
        // A head-only write to a sequence item never touches the next item, so a head it owns
        // is no reason to refuse.
        assert_eq!(
            render_with_comments(
                "a:\n  - b: 1\n  # own\n  - c: 2\n",
                ".a[0] head_comment = \"h\""
            )
            .trim_end(),
            "a:\n  # h\n  - b: 1\n  # own\n  - c: 2"
        );
        // A later stage can turn a scalar into a container: the head follows it.
        assert_eq!(
            render_with_comments("a: 1\nb: 2\n", ".a head_comment = \"y\" | .a = {\"x\": 1}")
                .trim_end(),
            "a:\n  # y\n  x: 1\nb: 2"
        );
        for (yaml, filter) in [
            ("a:\n  # own\n  b: 1\n", ".a head_comment = \"x\""),
            ("a:\n  b: 1\nc: 2\n", ".a foot_comment = \"x\""),
            ("a:\n  b: 1\nc: 2\n", ".a comments = \"x\""),
            ("a: {}\nc: 2\n", ".a head_comment = \"x\""),
            ("a: {b: 1}\nc: 2\n", ".a head_comment = \"x\""),
            // The head lives on the first entry, which a clear of the container's own slot
            // would not reach.
            (
                "a:\n  b: 1\nc: 2\n",
                ".a head_comment = \"h\" | .a head_comment = \"\"",
            ),
            (
                "a:\n  b: 1\nc: 2\n",
                ".a head_comment = \"h\" | .a comments = \"\"",
            ),
            // An alias prints as `*x`: there is no first entry to put the head above.
            ("a: &x\n  b: 1\nc: *x\nd: 1\n", ".c head_comment = \"h\""),
        ] {
            let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
            let mut sink = ErrorSink::default();
            let (groups, _) = evaluate_yaml_direct_filtered(
                yaml.as_bytes(),
                &expr,
                None,
                &mut sink,
                DirectEvalOptions {
                    need_comments: true,
                    strip_style: false,
                    sort_keys: false,
                    mark_json_sourced: false,
                    stop_at_error: false,
                    after_bom: false,
                },
            )
            .unwrap();
            assert!(
                groups.into_iter().flatten().next().is_none(),
                "{filter} on {yaml:?}"
            );
            assert_eq!(sink.report_count(), 1, "{filter} on {yaml:?}");
        }
    }
}
