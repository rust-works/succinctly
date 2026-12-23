//! The JSON printers: compact, indented, colored and `-S`, over cursors and owned values.

use super::*;

/// Trait for formatting JSON literals (scalars).
///
/// Streams formatted bytes directly into `out` so canonical numbers, integers,
/// and floats avoid temporary per-scalar `String` allocations.
pub(super) trait LiteralFormatter {
    /// Format a raw number from source JSON bytes (kept for unit tests).
    #[cfg(test)]
    fn format_raw_number<'a>(&self, raw: &'a [u8]) -> Cow<'a, str> {
        let mut buf = Vec::new();
        let _ = self.write_raw_number(&mut buf, raw);
        Cow::Owned(String::from_utf8(buf).expect("formatted number is ASCII"))
    }

    /// Write a raw number from source JSON bytes directly into `out`.
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()>;

    /// Write a computed floating-point number directly into `out`.
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()>;

    /// Write a computed integer directly into `out`.
    fn write_int<Out: Write>(&self, out: &mut Out, i: i64) -> std::io::Result<()> {
        let mut buf = [0u8; 20];
        out.write_all(format_i64_bytes(i, &mut buf))
    }

    /// Whether a NaN is spelled `NAN_COLOR_MARKER` (#5415). A constant per
    /// formatter, so the uncolored printers compile it away.
    fn marks_nan(&self) -> bool {
        false
    }
}

/// Write a computed `f64` using jq's bare-float or nonfinite display rule directly
/// into `out` with zero heap allocations.
#[inline]
fn write_jq_float<Out: Write>(out: &mut Out, f: f64) -> std::io::Result<()> {
    if f.is_finite() {
        let mut buf = [0u8; 48];
        out.write_all(format_jq_bare_float_bytes(f, &mut buf))
    } else {
        out.write_all(nonfinite_display_string::<JqSemantics>(f).as_bytes())
    }
}

/// jq-compatible formatter: reformats numbers according to jq's rules.
///
/// - Scientific notation normalized: `4e4` → `4E+4`
/// - Small negative exponents expanded: `1e-3` → `0.001`
/// - Uppercase E with explicit + sign
pub(super) struct JqCompatFormatter;

impl LiteralFormatter for JqCompatFormatter {
    #[inline]
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()> {
        // Fast path: an already-canonical RFC 8259 integer/decimal (no exponent,
        // no redundant leading zeros, no `0.000000x` scientific cutoff) echoes
        // verbatim with zero allocation and a single inline pass (#2206).
        if is_jq_canonical_number(raw) {
            return out.write_all(raw);
        }
        // The semi-index scanner accepts number *spans* more leniently than
        // RFC 8259 (leading zeros, multiple decimal points -- #966).
        if !validate::is_valid_number(raw) {
            return match OwnedValue::from_number_bytes::<JqSemantics>(raw) {
                OwnedValue::Int(i) => self.write_int(out, i),
                OwnedValue::Float(f) => self.write_float(out, f),
                OwnedValue::NumberLiteral(_, literal) => {
                    out.write_all(format_number_jq_compat(literal.as_bytes()).as_bytes())
                }
                _ => out.write_all(b"null"),
            };
        }
        out.write_all(format_number_jq_compat(raw).as_bytes())
    }

    #[inline]
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()> {
        write_jq_float(out, f)
    }
}

/// Preservation formatter: outputs raw bytes unchanged.
///
/// Useful for maintaining original number formatting from the source JSON.
pub(super) struct PreserveFormatter;

impl LiteralFormatter for PreserveFormatter {
    #[inline]
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()> {
        if raw.is_ascii() {
            return out.write_all(raw);
        }
        out.write_all(String::from_utf8_lossy(raw).as_bytes())
    }

    #[inline]
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()> {
        write_jq_float(out, f)
    }
}

/// Wraps a formatter so a NaN is spelled `NAN_COLOR_MARKER` rather than
/// `null`, for text only the colorizer will read (#5415). `format_json` does
/// the same through `JsonFormatOpts::mark_nan_for_color` (#3413): jq colors a
/// NaN's `null` as a number wrapping a null, not as a plain null.
pub(super) struct NanMarkingFormatter<F>(pub(super) F);

impl<F: LiteralFormatter> LiteralFormatter for NanMarkingFormatter<F> {
    #[inline]
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()> {
        self.0.write_raw_number(out, raw)
    }

    #[inline]
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()> {
        if f.is_nan() {
            return out.write_all(output::NAN_COLOR_MARKER.as_bytes());
        }
        self.0.write_float(out, f)
    }

    #[inline]
    fn write_int<Out: Write>(&self, out: &mut Out, i: i64) -> std::io::Result<()> {
        self.0.write_int(out, i)
    }

    fn marks_nan(&self) -> bool {
        true
    }
}

/// Writes a rendered JSON body to `out`, colored when `-C` asks for it, a
/// block at a time (#5415).
pub(super) fn write_json_body<Out: Write>(
    out: &mut Out,
    body: &[u8],
    config: &OutputConfig,
) -> std::io::Result<()> {
    if config.color_output {
        output::write_colorized_json(out, body, &config.color_scheme)
    } else {
        out.write_all(body)
    }
}

/// The bracket/brace-delimited, comma-and-indent-joined skeleton shared by
/// `print_json`'s and `print_owned_json`'s `Array`/`Object` arms (#3009
/// review): both walked a `len == 0` special case, a `compact` branch and a
/// pretty branch with identical comma/separator/indent placement, differing
/// only in what one element's own bytes are. Factored out so that skeleton
/// has one definition instead of four near-identical copies (two containers
/// x two printers) to keep in sync.
///
/// `write_item` gets `out` and one `T` (an array element, or an object's
/// `(key, value)` pair) and owns writing that element's bytes -- including,
/// for an object, the `"key":` prefix, since key escaping differs per
/// printer's `ascii_output` handling only in which string it escapes, not in
/// this skeleton.
///
/// `layout` bundles the four values `print_json`/`print_owned_json` already
/// compute together from `config`/`level` at the top of each function
/// (`compact` plus the three strings it gates) -- one group, not
/// `#[allow(clippy::too_many_arguments)]`'s usual `scratch`/`array_scratch`
/// situation of independent buffers that only look related.
/// Static newline + indentation tables so pretty-printing writes `\n` + indent
/// in a single `write_all` call with zero heap allocations at any depth.
const NL_SPACES: &[u8; 65] = b"\n                                                                ";
const SPACES: &[u8; 64] = b"                                                                ";
const NL_TABS: &[u8; 65] = b"\n\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t";
const TABS: &[u8; 64] = b"\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t";

/// Write `\n` followed by `indent` repeated `level` times with zero heap allocations.
#[inline]
pub(super) fn write_newline_indent<Out: Write>(
    out: &mut Out,
    indent: &str,
    level: usize,
) -> std::io::Result<()> {
    let unit = indent.as_bytes();
    if level == 0 || unit.is_empty() {
        return out.write_all(b"\n");
    }
    let total = unit.len() * level;
    if unit[0] == b' ' {
        if total <= SPACES.len() {
            return out.write_all(&NL_SPACES[..=total]);
        }
        out.write_all(NL_SPACES)?;
        let mut rem = total - SPACES.len();
        while rem > 0 {
            let chunk = rem.min(SPACES.len());
            out.write_all(&SPACES[..chunk])?;
            rem -= chunk;
        }
        Ok(())
    } else if unit[0] == b'\t' {
        if total <= TABS.len() {
            return out.write_all(&NL_TABS[..=total]);
        }
        out.write_all(NL_TABS)?;
        let mut rem = total - TABS.len();
        while rem > 0 {
            let chunk = rem.min(TABS.len());
            out.write_all(&TABS[..chunk])?;
            rem -= chunk;
        }
        Ok(())
    } else {
        out.write_all(b"\n")?;
        for _ in 0..level {
            out.write_all(unit)?;
        }
        Ok(())
    }
}

struct JsonContainerLayout<'a> {
    pub(super) compact: bool,
    pub(super) indent: &'a str,
    pub(super) level: usize,
}

fn write_json_container<Out, I, T>(
    out: &mut Out,
    items: I,
    len: usize,
    brackets: (u8, u8),
    layout: &JsonContainerLayout<'_>,
    mut write_item: impl FnMut(&mut Out, T) -> Result<()>,
) -> Result<()>
where
    Out: Write,
    I: IntoIterator<Item = T>,
{
    let (open, close) = brackets;
    let JsonContainerLayout {
        compact,
        indent,
        level,
    } = *layout;
    if len == 0 {
        out.write_all(&[open, close])?;
        return Ok(());
    }
    out.write_all(&[open])?;
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        if !compact {
            write_newline_indent(out, indent, level + 1)?;
        }
        write_item(out, item)?;
    }
    if !compact {
        write_newline_indent(out, indent, level)?;
    }
    out.write_all(&[close])?;
    Ok(())
}

/// Print a JqValue as JSON using the provided literal formatter.
///
/// This is the unified printer that handles JSON structure (arrays, objects,
/// indentation) while delegating literal formatting to the formatter.
///
/// **Since #5497 the recursion stops at jq's print depth**: anything more than
/// [`succinctly::jq::JQ_MAX_PRINT_DEPTH`] (256) levels down is written as jq's
/// `<skipped: too deep>` marker, so this writer never recurses past 257 levels
/// and the `MAX_VALUE_TREE_DEPTH` guard the rest of this comment describes was
/// removed from it as unreachable. The history stays for the ceiling's other
/// consumers.
///
/// Guarded against adversarially deep JSON input (thousands of nested
/// arrays/objects, which would otherwise recurse this writer once per
/// nesting level and overflow the stack) by the
/// [`succinctly::jq::MAX_VALUE_TREE_DEPTH`] ceiling (384) -- **not**
/// [`succinctly::jq::eval_generic::MAX_NESTING_DEPTH`] (256), despite this
/// function importing that constant too for an unrelated panic-message
/// check elsewhere in this file. Before #1819, this writer used
/// `MAX_NESTING_DEPTH` for its own guard, one level lower than
/// `MAX_VALUE_TREE_DEPTH` -- the ceiling every *other* value-tree consumer
/// in the binary already honors (`OwnedValue::to_json`, `compare_values`,
/// `eval.rs`'s own `to_owned`, `reconcile_presentation`,
/// `format_json_impl`). A value strictly between the two limits passed
/// every construction-time guard, started printing, and only failed
/// **mid-write** -- after this function had already flushed up to 256
/// levels of syntactically-incomplete JSON to `out` (`anyhow::ensure!`
/// fires per-level, so every shallower stack frame's own opening
/// delimiter is already written by the time a deeper frame raises).
/// Matching `MAX_VALUE_TREE_DEPTH` closes that gap: nothing that passes
/// this crate's own construction-time depth ceiling can trip a *stricter*
/// one at print time. This function's own measured debug-build crash
/// boundary is 600-700 (see `MAX_NESTING_DEPTH`'s doc comment), so 384
/// leaves the same order of headroom `MAX_VALUE_TREE_DEPTH` itself was
/// tuned against for its own tightest consumer (580) -- comfortably safe.
/// A pure-cursor document deeper than 384 (no `OwnedValue` construction
/// involved at all) still hits this same corrupted-partial-output pattern,
/// just at the higher threshold -- eliminating that residual would need a
/// depth pre-check ahead of any writing, which isn't cheap to do generically
/// for an arbitrary cursor; #1819 scopes this fix to closing the
/// construction/print ceiling mismatch, not that broader limitation.
/// Unlike `eval_generic::to_owned`'s own guard (a panic, since that
/// function sits too deep in the evaluator's hot path for a `Result`-based
/// fix), this one is a clean, catchable `anyhow` error: a query like the
/// bare identity `.` never materializes an `OwnedValue` tree at all (it
/// stays lazy, streaming straight from the `JsonCursor`), so `to_owned`'s
/// own guard never gets a chance to fire for it -- this is the one
/// recursive step that shape always goes through, and it already returns
/// `Result` and already threads a `level` parameter (previously used only
/// for indentation, reused here as the depth counter), so there's no reason
/// to give up the clean failure mode the way `to_owned` had to.
#[allow(clippy::too_many_arguments)] // STYLE-0004: `array_scratch` (#1643) joins `scratch`
                                     // (#1385) as a second recursion-threaded buffer with its own distinct element type -- each
                                     // exists solely to give one specific container arm (object, array) a shared allocation instead
                                     // of a fresh `Vec` per container, so bundling them into one struct would hide that they're
                                     // independent, not a related group the way `DirectEvalOptions`'s bools are.
pub(super) fn print_json<F, Out, Wrd>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
    scratch: &mut Vec<PreparedField>,
    // #1643: shared stack for the array arm's own single-walk validation,
    // same `base`/`truncate` discipline as `scratch` above and for the same
    // reason -- a fresh `Vec` per array measured as a real cost here, not
    // just for objects: the `arrays` perf-guard shape (#1523) is a top-level
    // array of ~100K 5-element arrays, so a fresh heap allocation per *inner*
    // array (100K of them) was still enough on its own to push
    // `arrays_identity` over the 5% threshold even after the double-walk fix
    // removed the dominant cost. Holds `(bp_pos, value_start)` pairs -- see
    // `PreparedField::value_start`'s doc comment for why `usize::MAX` is the
    // sentinel rather than `Option<usize>`.
    array_scratch: &mut Vec<(usize, usize)>,
    // #1643: when `value` is a `JqValue::Cursor` and the caller has
    // *already* called `text_position()` on it (to check the delimiter
    // preceding it against a sibling), it's passed through here so the
    // `Cursor` arm below can call `value_at` instead of `value` --
    // `text_position()` is a rank/select lookup, not free, and every
    // array/object element already pays for it once at the call site.
    // `None` for a value with no such caller-side lookup (the top-level
    // call, or any non-`Cursor` variant, which ignores this either way).
    known_text_pos: Option<usize>,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
    Wrd: Clone + AsRef<[u64]>,
{
    // STYLE-0013-TAIL: same pre-resolved-position shape as
    // `validate_json_delimiters` above -- an explicit `is_empty()` arm
    // checking `trailing_element_gap_ok(open_pos + 1, ..)`, which is
    // `container_gap_ok`'s body, and a `last_gap_end` arm for the rest. Both
    // halves are covered, so this is not a #2594 site; it simply cannot
    // route through a helper that dispatches on `Option<last>` instead of
    // taking the gap position it already holds.
    // STYLE-0013: the object arm below calls `preceding_gap_ok` directly,
    // not `key_delimiter_ok`/`value_delimiter_ok` -- this is the streaming
    // writer's own single-walk validate-then-write pass (#1643), reusing
    // `k.start()`/`field.value_cursor().text_position()` this same walk
    // already resolved to build the output rather than a second decode.
    // Routing through the library-side wrappers only accepts an
    // already-resolved `DocumentValue`/cursor pair, which is exactly what
    // this walk is resolving for the first time as it goes.
    // #5497: past jq's print depth, jq's writer prints a marker where the value would be. A
    // formatter that marks a NaN writes text that is about to be colored, which takes the
    // marker's colored placeholder.
    if level > succinctly::jq::JQ_MAX_PRINT_DEPTH {
        let marker = output::SkippedKind::of_jq_value(value).marker(formatter.marks_nan());
        return Ok(out.write_all(marker.as_bytes())?);
    }
    // `config.compact` alone: `--indent 0` sets an empty indent with `compact` false, and jq
    // 1.8 prints that with its newlines and no indentation (jqlang/jq#3232, "Fix `--indent 0`
    // implicitly enabling `--compact-output`"; #7605). jq 1.7.1 printed it compactly, which
    // #3155 had pinned on every route. `format_json` (`output.rs`) reads the same flag.
    let compact = config.compact;
    let indent = config.indent_string.as_str();
    let space_after_colon = if compact { "" } else { " " };
    let container_layout = JsonContainerLayout {
        compact,
        indent,
        level,
    };

    match value {
        JqValue::Null => out.write_all(b"null")?,
        JqValue::Bool(true) => out.write_all(b"true")?,
        JqValue::Bool(false) => out.write_all(b"false")?,
        JqValue::Int(n) => formatter.write_int(out, *n)?,
        JqValue::Float(f) => formatter.write_float(out, *f)?,
        JqValue::RawNumber(bytes) => {
            formatter.write_raw_number(out, bytes)?;
        }
        JqValue::NumberLiteral(literal) => {
            formatter.write_raw_number(out, literal.as_bytes())?;
        }
        JqValue::Cursor(c) => {
            use succinctly::json::light::StandardJson;
            // #1643: reuse the caller's `text_position()` lookup when it
            // handed one in, instead of `value()` redoing it -- see
            // `known_text_pos`'s own doc comment above. Kept as its own
            // binding (rather than only inside the `Some` arm below) so the
            // container arms further down can reuse it for #1676's
            // trailing/empty-gap check without a second rank/select call.
            let container_pos = known_text_pos.or_else(|| c.text_position());
            let resolved = match container_pos {
                Some(text_pos) => c.value_at(text_pos),
                None => StandardJson::Error("invalid cursor position"),
            };
            match resolved {
                StandardJson::Null => out.write_all(b"null")?,
                StandardJson::Spelled(kind, _) => {
                    out.write_all(kind.canonical_text().as_bytes())?;
                }
                StandardJson::Bool(true) => out.write_all(b"true")?,
                StandardJson::Bool(false) => out.write_all(b"false")?,
                // A cursor can point into reindex-bridge text: its tokens
                // print as the value they stand for, never as a spelling
                // (#3034) -- the `JqValue::Float` arm above.
                StandardJson::Number(n) => match n.bridge_value() {
                    Some(f) => formatter.write_float(out, f)?,
                    None => formatter.write_raw_number(out, n.raw_bytes())?,
                },
                StandardJson::String(s) => {
                    // Zero-copy optimization when the source span needs no
                    // re-encoding under jq's own escape convention -- see
                    // `write_json_string_zero_copy`'s own doc comment
                    // (#2591/#2592) for the raw-DEL-byte exception.
                    let (raw, escaped, has_del) = s.raw_and_escaped();
                    write_json_string_zero_copy(out, raw, escaped, has_del, s, config)?;
                }
                StandardJson::Array(elements) => {
                    if elements.is_empty() {
                        // #1676: a stray `,`/`:` inside an apparently-empty
                        // array (`[,]`) -- cheap since there's no subtree
                        // to scan, just the gap between `[` and `]`.
                        if let Some(open_pos) = container_pos {
                            if !c.trailing_element_gap_ok(open_pos + 1, b']') {
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(c.text()),
                                )
                                .into());
                            }
                        }
                        out.write_all(b"[]")?;
                    } else {
                        // #1643: validate every element's preceding
                        // delimiter *before* writing anything, same
                        // discipline as the object arm below. Since #3265
                        // `out` is a per-record buffer, so this fails fast
                        // rather than guarding stdout.
                        //
                        // Walked exactly once: a first cut called
                        // `elements.cursor_iter()` a second time for the
                        // write loop, re-navigating the same BP siblings
                        // it had just walked for the check -- the same
                        // shape of re-walk the object arm's own comment
                        // below measured at 8-9% of `sjq '.'` over a 10 MB
                        // document, and here it cost 12-15% of instruction
                        // count on a large flat array (#1643 perf-guard
                        // failure, arrays_identity). Recording each
                        // element's BP position -- not a whole
                        // `JsonCursor`, for the same reason `PreparedField`
                        // hoists `text`/`index` into `Frame` rather than
                        // storing them per element -- plus its
                        // already-resolved `text_position()` lets the
                        // write loop reconstruct the cursor via
                        // `Frame::cursor` instead of re-deriving it.
                        //
                        // `array_scratch` is the shared buffer threaded
                        // through the whole recursion (see its own doc
                        // comment on `print_json`'s signature): this
                        // array's elements occupy `base..`, a nested array
                        // appends past that and truncates back on the way
                        // out, same stack discipline `scratch` already uses
                        // for object fields.
                        let frame = Frame {
                            text: c.text(),
                            index: c.index(),
                        };
                        let base = array_scratch.len();
                        // #1676: the last element's own end position (cheap
                        // for a scalar; `None` for a container -- see
                        // `scalar_text_end`'s own doc comment) lets a
                        // trailing `,` before `]` (`[1,2,]`) be caught
                        // below, before anything is written. Reuses `pos`
                        // (already resolved by `check_preceding_delimiter`)
                        // via `value_at` rather than `child_cursor.value()`,
                        // which would re-derive the same position a second
                        // time -- see `scalar_text_end`'s own doc comment on
                        // why that matters on this hot path specifically.
                        // Resolved for the last element only, after the
                        // loop: every element's value used to be built here
                        // and discarded, and since #3222 building a number
                        // validates its span.
                        let mut last_child = None;
                        for (i, child_cursor) in elements.cursor_iter().enumerate() {
                            let pos = check_preceding_delimiter(&child_cursor, i)?;
                            array_scratch
                                .push((child_cursor.bp_position(), pos.unwrap_or(usize::MAX)));
                            last_child = Some((child_cursor, pos));
                        }
                        let last_gap_end = last_child.and_then(|(child_cursor, pos)| {
                            pos.and_then(|s| child_cursor.last_child_text_end(s))
                        });
                        if let Some(gap_start) = last_gap_end {
                            if !c.trailing_element_gap_ok(gap_start, b']') {
                                array_scratch.truncate(base);
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(c.text()),
                                )
                                .into());
                            }
                        }
                        if compact {
                            out.write_all(b"[")?;
                            for i in base..array_scratch.len() {
                                let (bp, value_start) = array_scratch[i];
                                if i > base {
                                    out.write_all(b",")?;
                                }
                                let child_value = JqValue::Cursor(frame.cursor(bp));
                                let known_text_pos =
                                    (value_start != usize::MAX).then_some(value_start);
                                print_json(
                                    out,
                                    &child_value,
                                    formatter,
                                    config,
                                    level + 1,
                                    scratch,
                                    array_scratch,
                                    known_text_pos,
                                )?;
                            }
                            out.write_all(b"]")?;
                        } else {
                            out.write_all(b"[")?;
                            for i in base..array_scratch.len() {
                                let (bp, value_start) = array_scratch[i];
                                if i > base {
                                    out.write_all(b",")?;
                                }
                                write_newline_indent(out, indent, level + 1)?;
                                let child_value = JqValue::Cursor(frame.cursor(bp));
                                let known_text_pos =
                                    (value_start != usize::MAX).then_some(value_start);
                                print_json(
                                    out,
                                    &child_value,
                                    formatter,
                                    config,
                                    level + 1,
                                    scratch,
                                    array_scratch,
                                    known_text_pos,
                                )?;
                            }
                            write_newline_indent(out, indent, level)?;
                            out.write_all(b"]")?;
                        }
                        array_scratch.truncate(base);
                    }
                }
                StandardJson::Object(fields) => {
                    if fields.is_empty() {
                        // #1676: a stray `,`/`:` inside an apparently-empty
                        // object (`{,}`) -- same reasoning as the array
                        // arm's own empty-case check above.
                        if let Some(open_pos) = container_pos {
                            if !c.trailing_element_gap_ok(open_pos + 1, b'}') {
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(c.text()),
                                )
                                .into());
                            }
                        }
                        out.write_all(b"{}")?;
                    } else {
                        // #1385: jq collapses a repeated key to its first
                        // position holding its last value, so the printer --
                        // the only place a cursor-backed object reaches
                        // output -- must too. That one change settles `.`,
                        // `.[0]`, `first(.[])` and `last(.[])` together: they
                        // diverged only because the value arriving here was
                        // still a cursor.
                        //
                        // A source-preserving convention keeps every
                        // occurrence *on output*. Reproducing the input
                        // verbatim is that extension's purpose, and ADR-0018
                        // rule 5 allows it because no reference-defined
                        // filter is perturbed. The evaluator is not exempt --
                        // see `docs/compliance/jq/limitations.md`.
                        //
                        // The field list is walked exactly once. `uncons` is
                        // BP navigation -- two sibling hops per field -- so
                        // re-walking it purely to probe for duplicates cost
                        // 8-9% of `sjq '.'` over a 10 MB document, an order
                        // more than the key text scan did. Recording each
                        // key's span on the way past costs nothing extra and
                        // hands the write loops below a span they no longer
                        // have to find for themselves.
                        //
                        // `scratch` is one buffer shared by the whole
                        // recursion, used as a stack: this object's fields
                        // occupy `base..end`, a nested object appends past
                        // `end` and truncates back on the way out. A fresh
                        // `Vec` per object instead measured ~3% on the same
                        // document -- small objects are the common case, so
                        // the allocator traffic showed up rather than the
                        // copying.
                        let frame = Frame {
                            text: c.text(),
                            index: c.index(),
                        };
                        let base = scratch.len();
                        // Driven by `uncons` rather than `for field in fields`
                        // so the walk's final position survives the loop: the
                        // `Iterator` adaptor discards it, and recovering it
                        // afterwards would mean a second `uncons` per field --
                        // the very re-walk the comment above measured at 8-9%
                        // of `sjq '.'` over 10 MB. This is the same single
                        // walk, just keeping its own tail.
                        let mut remaining = fields;
                        let mut field_index = 0usize;
                        // #1676: mirrors the array arm's own tracking, for
                        // the last field's *value* rather than an element --
                        // resolved after the loop, for the last field only.
                        let mut last_value = None;
                        while let Some((field, rest)) = remaining.uncons() {
                            // The `_` arm is *not* unreachable, whatever this
                            // comment used to claim: nothing enforces the JSON
                            // grammar on the default path, so `{invalid: 1}`
                            // reaches here with a bareword key (#1194). It
                            // used to record an empty span, which
                            // `write_object_key` then wrote as nothing at all
                            // -- including the colon -- producing `{1}`.
                            //
                            // Raised here rather than left to
                            // `write_object_key` so the whole object is
                            // rejected before its opening `{` goes out: that
                            // one still raises, but by then the brace has been
                            // written and stdout carries a stray `{`.
                            let StandardJson::String(k) = field.key() else {
                                scratch.truncate(base);
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(frame.text),
                                )
                                .into());
                            };
                            // #1643: this key must be preceded by a `,` (or
                            // nothing, if it's the object's first field), and
                            // its value must be preceded by a `:` -- neither
                            // is enforced anywhere else on this path. See
                            // `preceding_gap_ok` for why a missing/doubled
                            // trailing comma is what this catches, not a
                            // trailing one. `k.start()` reuses the position
                            // `field.key()` just resolved above rather than
                            // asking `field.key_cursor()` to re-derive it.
                            let key_start = k.start();
                            let value_start = field.value_cursor().text_position();
                            if let Some(value_start) = value_start {
                                let comma_expected =
                                    if field_index == 0 { None } else { Some(b',') };
                                if !preceding_gap_ok(frame.text, key_start, comma_expected)
                                    || !preceding_gap_ok(frame.text, value_start, Some(b':'))
                                {
                                    scratch.truncate(base);
                                    return Err(MalformedJsonError::new(
                                        EvalError::malformed_json_text(frame.text),
                                    )
                                    .into());
                                }
                            }
                            // #1676: same last-child tracking as the array
                            // arm, reusing `value_start` via `value_at`
                            // rather than `field.value_cursor().value()`,
                            // which would re-derive it.
                            last_value = Some((field.value_cursor(), value_start));
                            let (raw, escaped, has_del) = k.raw_and_escaped();
                            scratch.push(PreparedField {
                                key_bp: field.key_cursor().bp_position(),
                                value_bp: field.value_cursor().bp_position(),
                                value_start: value_start.unwrap_or(usize::MAX),
                                raw_start: key_start,
                                raw_len: raw.len(),
                                escaped,
                                has_del,
                            });
                            remaining = rest;
                            field_index += 1;
                        }
                        // An odd number of BP children means the text was
                        // never `key: value` -- `{invalid}`, `{"a"}`, or the
                        // trailing `2` of `{invalid, "b":2}`. `uncons` drops
                        // that child silently, so without this the object
                        // printed as `{}` (or one field short) at exit 0
                        // (#1194). Checked before the opening `{` is written
                        // so the raise leaves no partial record behind.
                        //
                        // Free for a well-formed object: the walk ends with a
                        // `None` key cursor, which `ends_unpaired` answers
                        // without touching the BP tree at all.
                        if remaining.ends_unpaired() {
                            scratch.truncate(base);
                            return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                                frame.text,
                            ))
                            .into());
                        }
                        let last_gap_end = last_value.and_then(|(value_cursor, value_start)| {
                            value_start.and_then(|s| value_cursor.last_child_text_end(s))
                        });
                        if let Some(gap_start) = last_gap_end {
                            if !c.trailing_element_gap_ok(gap_start, b'}') {
                                scratch.truncate(base);
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(frame.text),
                                )
                                .into());
                            }
                        }
                        // The collapse compacts this object's own slots,
                        // `base..base + count`; the slots after them stay
                        // where they are until the truncate below, so a
                        // nested object still appends past the end.
                        let count = if !config.convention.preserves_source_values() {
                            match collapse_duplicate_fields(&mut scratch[base..], &frame) {
                                Ok(count) => count,
                                Err(e) => {
                                    scratch.truncate(base);
                                    return Err(MalformedJsonError::new(e).into());
                                }
                            }
                        } else {
                            scratch.len() - base
                        };
                        if config.sort_keys && count > 1 {
                            if let Err(e) =
                                sort_cursor_object_fields(&mut scratch[base..base + count], &frame)
                            {
                                scratch.truncate(base);
                                return Err(e);
                            }
                        }

                        out.write_all(b"{")?;
                        for i in 0..count {
                            let field = scratch[base + i];
                            if i > 0 {
                                out.write_all(b",")?;
                            }
                            if !compact {
                                write_newline_indent(out, indent, level + 1)?;
                            }
                            write_object_key(out, &frame, &field, config, space_after_colon)?;
                            let child_value = JqValue::Cursor(frame.cursor(field.value_bp));
                            // #1643: `value_start` was already resolved by
                            // the check above (or is the sentinel, if that
                            // check's own lookup came back `None`) -- see
                            // `PreparedField::value_start`'s doc comment.
                            let known_text_pos =
                                (field.value_start != usize::MAX).then_some(field.value_start);
                            print_json(
                                out,
                                &child_value,
                                formatter,
                                config,
                                level + 1,
                                scratch,
                                array_scratch,
                                known_text_pos,
                            )?;
                        }
                        if !compact {
                            write_newline_indent(out, indent, level)?;
                        }
                        out.write_all(b"}")?;
                        // Hand this object's slots back to the shared stack.
                        // Without it the buffer would keep every field of
                        // every object printed so far, growing with the whole
                        // document rather than with its nesting depth.
                        scratch.truncate(base);
                    }
                }
                // A structurally malformed value the semi-index accepted as a
                // span but could not classify (`[xyz123]`, `[tru]`). An
                // earlier attempt to raise here predated `MalformedJsonError`
                // (added for the object-member check just above): without
                // it, bailing produced a truncated document at a *generic*
                // exit 1 -- worse on every axis than the silent `null` it
                // replaced, so it was reverted back to `null` (#1194). That
                // convention exists now, so reuse it: a clean diagnostic and
                // jq's own exit 5 instead of a silent wrong answer (#1641).
                // Since #3265 `out` is the record buffer, so the siblings
                // already rendered here never reach stdout.
                StandardJson::Error(_) => {
                    return Err(
                        MalformedJsonError::new(EvalError::malformed_json_text(c.text())).into(),
                    );
                }
            }
        }
        JqValue::String(s) => {
            write_json_string_escaped(out, s, config.ascii_output)?;
        }
        JqValue::Array(arr) => {
            write_json_container(
                out,
                arr.iter(),
                arr.len(),
                (b'[', b']'),
                &container_layout,
                |out, v| {
                    // #3909: an element that is a cursor (a `LazySeq`'s) is
                    // echoed whole when it can be, not walked field by field.
                    if let Some(span) = echoable_span(v, config, level + 1) {
                        return Ok(out.write_all(span.as_bytes())?);
                    }
                    print_json(
                        out,
                        v,
                        formatter,
                        config,
                        level + 1,
                        scratch,
                        array_scratch,
                        None,
                    )
                },
            )?;
        }
        JqValue::Object(obj) => {
            if config.sort_keys && obj.len() > 1 {
                print_jq_object_sorted(
                    out,
                    obj,
                    formatter,
                    config,
                    level,
                    &container_layout,
                    scratch,
                    array_scratch,
                )?;
            } else {
                write_json_container(
                    out,
                    obj.iter(),
                    obj.len(),
                    (b'{', b'}'),
                    &container_layout,
                    |out, (k, v)| {
                        write_json_string_escaped(out, k, config.ascii_output)?;
                        out.write_all(if compact { b":" } else { b": " })?;
                        // #3909: as the array arm above.
                        if let Some(span) = echoable_span(v, config, level + 1) {
                            return Ok(out.write_all(span.as_bytes())?);
                        }
                        print_json(
                            out,
                            v,
                            formatter,
                            config,
                            level + 1,
                            scratch,
                            array_scratch,
                            None,
                        )
                    },
                )?;
            }
        }
        // Genuinely lazy: stream each key's raw bytes straight from its
        // cursor, same zero-copy convention as `JqValue::Cursor`'s
        // `StandardJson::Object` arm above — never collects a `Vec<String>`
        // first. Compact/pretty duplicated as two full loops, matching the
        // `StandardJson::Array`/`StandardJson::Object` arms above rather
        // than branching mid-loop.
        JqValue::LazyKeysArray { fields, collapse } => {
            use succinctly::json::light::StandardJson as SJ;
            // The unpaired-child half of #1194, checked before the `[` --
            // it is O(1) (`ends_unpaired` answers from a `None` cursor
            // without touching the BP tree), so it is free on well-formed
            // input.
            //
            // The non-string-key half is *not* checked up front, and that is
            // deliberate. This writer streams straight to `out` and cannot
            // rewind, so catching it early would mean a second walk over
            // every key -- and `keys_unsorted` over a 2 MB `wide` document is
            // one of the workloads `scripts/perf-guard.py` pins precisely
            // because it is sensitive to exactly that. The per-key arms below
            // raise instead, after the bracket and earlier keys are
            // rendered. Since #3265 that render goes to the record buffer in
            // `write_output_jq_value`, so stdout gets none of it.
            if let Some(tail) = fields.unpaired_tail() {
                return Err(
                    MalformedJsonError::new(EvalError::malformed_json_text(tail.text())).into(),
                );
            }
            if fields.is_empty() {
                out.write_all(b"[]")?;
            } else if compact {
                out.write_all(b"[")?;
                // Iterated by `by_ref` so the walk's own
                // answer to "did this object end on an orphan?" survives it
                // (#1194). `unpaired_tail` above cannot see that: asked of
                // the list's *head* it reports only on the first child, so
                // `{"a":1, invalid}` reads as well formed there and used to
                // print a complete, wrong `["a"]` at exit 0.
                let mut keys = DistinctKeyCursors::new(fields, *collapse);
                let mut doc_text: Option<&[u8]> = None;
                for (i, (key, key_cursor)) in keys.by_ref().enumerate() {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    doc_text = Some(key_cursor.text());
                    let SJ::String(k) = key else {
                        // Reachable, and the reason this raise comes after
                        // the `[` is rendered: the check above it is the
                        // O(1) `unpaired_tail` one, which catches `{invalid}`
                        // but says nothing about a key's *type*. Catching
                        // that before the bracket would need a second walk
                        // over every key, on a path `scripts/perf-guard.py`
                        // pins -- so it is caught here instead, after the
                        // bracket is already out. Raising still beats the
                        // `[,"b"]` this used to print at exit 0 (#1194); see
                        // `docs/compliance/jq/limitations.md`.
                        return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                            key_cursor.text(),
                        ))
                        .into());
                    };
                    // Zero-copy optimization when the source span needs no
                    // re-encoding under jq's own escape convention -- see
                    // `write_json_string_zero_copy`'s own doc comment
                    // (#2591/#2592) for the raw-DEL-byte exception.
                    let (raw, escaped, has_del) = k.raw_and_escaped();
                    write_json_string_zero_copy(out, raw, escaped, has_del, k, config)?;
                }
                bail_if_keys_malformed(&keys, doc_text)?;
                out.write_all(b"]")?;
            } else {
                out.write_all(b"[")?;
                // See the compact branch above for why the iterator is kept
                // alive past the loop (#1194).
                let mut keys = DistinctKeyCursors::new(fields, *collapse);
                let mut doc_text: Option<&[u8]> = None;
                for (i, (key, key_cursor)) in keys.by_ref().enumerate() {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    doc_text = Some(key_cursor.text());
                    write_newline_indent(out, indent, level + 1)?;
                    let SJ::String(k) = key else {
                        return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                            key_cursor.text(),
                        ))
                        .into());
                    };
                    let (raw, escaped, has_del) = k.raw_and_escaped();
                    write_json_string_zero_copy(out, raw, escaped, has_del, k, config)?;
                }
                bail_if_keys_malformed(&keys, doc_text)?;
                write_newline_indent(out, indent, level)?;
                out.write_all(b"]")?;
            }
        }
        // Genuinely lazy, same convention as `LazyKeysArray` above: no
        // `Vec<OwnedValue::Int>`/child `JqValue`s ever built, just ASCII
        // digits written straight to `out` (#684).
        JqValue::LazyIndexRange(len) => {
            let mut num_buf = [0u8; 20];
            if *len == 0 {
                out.write_all(b"[]")?;
            } else if compact {
                out.write_all(b"[")?;
                for i in 0..*len {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    out.write_all(format_u64_bytes(i as u64, &mut num_buf))?;
                }
                out.write_all(b"]")?;
            } else {
                out.write_all(b"[")?;
                for i in 0..*len {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    write_newline_indent(out, indent, level + 1)?;
                    out.write_all(format_u64_bytes(i as u64, &mut num_buf))?;
                }
                write_newline_indent(out, indent, level)?;
                out.write_all(b"]")?;
            }
        }
    }
    Ok(())
}

/// [`print_json`]'s twin for a result that is **already owned** (#3009).
///
/// `GenericResult::Owned`/`ManyOwned`/`Partial` and the sorted-`keys` arm all
/// hand `jq_runner` a finished `OwnedValue`. Printing it used to mean
/// rebuilding it as a `JqValue` first (`JqValue::try_from_owned`), which
/// walks the tree object by object, freeing each source map and immediately
/// allocating the destination one. Since #3000 the two enums are 32 and 40
/// bytes, so those two chunk sizes land in different allocator bins and
/// nothing freed fits what is asked for next -- DHAT on
/// `wide_10mb | to_entries` measured *less* live heap at peak than the
/// pre-#3000 base (454 MB vs 533 MB) with more RSS, the difference being
/// holes. See ADR-0024 option G.
///
/// **This function's contract is byte-for-byte equality with
/// `print_json(&JqValue::try_from_owned(v))`, not "correct JSON".** That is
/// achievable by construction rather than by care, because
/// `JqValue::from_owned_at_depth` (`src/jq/lazy.rs`) is a total, structure-
/// preserving map from `OwnedValue`'s 7 variants onto 7 of `JqValue`'s: each
/// arm below is therefore the composition of that map with `print_json`'s
/// corresponding arm, and can be read off against it side by side.
/// `print_owned_json_matches_print_json_3009` sweeps the pair over every
/// output configuration rather than trusting the reading.
///
/// Two arms carry the whole risk, both number-shaped:
///
/// - `NumberLiteral`'s `NumberRepr` is **deliberately discarded** (`_`), the
///   way `from_owned_at_depth` discards it. It is not spare information to
///   make use of here: `stream.rs`'s own owned writer does dispatch on it,
///   and that is exactly why it prints `null` for `1e400` where this path
///   must print `1E+400` (pinned in `tests/jq_cli_tests.rs`). The `_` is
///   load-bearing.
/// - Every scalar goes through the caller's `F: LiteralFormatter` rather
///   than any local formatting. That is what keeps a computed `infinite`
///   printing as `1.7976931348623157e+308`: the non-finite rule lives in
///   `format_float`'s `nonfinite_display_string` call, and re-deriving it
///   here would be a second copy to drift.
///
/// No `scratch`/`array_scratch`/`known_text_pos`: those exist for
/// `print_json`'s `Cursor` arm, and `Cursor`/`RawNumber`/`LazyKeysArray`/
/// `LazyIndexRange` are all unreachable from an owned tree.
///
/// Past [`succinctly::jq::JQ_MAX_PRINT_DEPTH`] levels it writes jq's
/// `<skipped: too deep>` marker, as `print_json` does (#5497), so it never
/// recurses past 257 levels. The depth `ensure!` it used to mirror from
/// `print_json` went with that. An over-deep owned value used to be refused before any byte was
/// written; #5554 retired that refusal, so this marker is the only bound and is what such a value
/// prints. `print_owned_json_stops_at_print_depth_3009` pins it.
pub(super) fn print_owned_json<F, Out>(
    out: &mut Out,
    value: &OwnedValue,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
{
    // #5497: as in `print_json`.
    if level > succinctly::jq::JQ_MAX_PRINT_DEPTH {
        let marker = output::SkippedKind::of(value).marker(formatter.marks_nan());
        return Ok(out.write_all(marker.as_bytes())?);
    }
    // `config.compact` alone: `--indent 0` sets an empty indent with `compact` false, and jq
    // 1.8 prints that with its newlines and no indentation (jqlang/jq#3232, "Fix `--indent 0`
    // implicitly enabling `--compact-output`"; #7605). jq 1.7.1 printed it compactly, which
    // #3155 had pinned on every route. `format_json` (`output.rs`) reads the same flag.
    let compact = config.compact;
    let indent = config.indent_string.as_str();
    let container_layout = JsonContainerLayout {
        compact,
        indent,
        level,
    };

    match value {
        OwnedValue::SpelledScalar(kind, _) => {
            return print_owned_json(out, &kind.canonical(), formatter, config, level);
        }
        OwnedValue::Null => out.write_all(b"null")?,
        OwnedValue::Bool(true) => out.write_all(b"true")?,
        OwnedValue::Bool(false) => out.write_all(b"false")?,
        OwnedValue::Int(n) => formatter.write_int(out, *n)?,
        OwnedValue::Float(f) => formatter.write_float(out, *f)?,
        // The `_` on the repr is load-bearing -- see this function's doc.
        //
        // A computed NaN is a literal whose text is `null` and whose repr says
        // NaN, so a marking formatter reads it from there (#5415).
        OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f), _)
            if formatter.marks_nan() && f.is_nan() =>
        {
            out.write_all(output::NAN_COLOR_MARKER.as_bytes())?;
        }
        OwnedValue::NumberLiteral(_, literal) => {
            formatter.write_raw_number(out, literal.as_bytes())?;
        }
        OwnedValue::String(s) => {
            write_json_string_escaped(out, s, config.ascii_output)?;
        }
        OwnedValue::Array(arr) => {
            write_json_container(
                out,
                arr.iter(),
                arr.len(),
                (b'[', b']'),
                &container_layout,
                |out, v| print_owned_json(out, v, formatter, config, level + 1),
            )?;
        }
        OwnedValue::Object(obj) => {
            if config.sort_keys && obj.len() > 1 {
                print_owned_object_sorted(out, obj, formatter, config, level, &container_layout)?;
            } else {
                write_json_container(
                    out,
                    obj.iter(),
                    obj.len(),
                    (b'{', b'}'),
                    &container_layout,
                    |out, (k, v)| {
                        write_json_string_escaped(out, k, config.ascii_output)?;
                        out.write_all(if compact { b":" } else { b": " })?;
                        print_owned_json(out, v, formatter, config, level + 1)
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// Out-of-line `-S` key sorter for cursor-backed JSON objects so the recursive
/// `print_json` frame stays small when `-S` is off.
#[cold]
#[inline(never)]
fn sort_cursor_object_fields<Wrd: Clone + AsRef<[u64]>>(
    fields_slice: &mut [PreparedField],
    frame: &Frame<'_, Wrd>,
) -> Result<()> {
    let text = frame.text;
    if fields_slice.iter().all(|f| !f.escaped) {
        succinctly::util::sort::sort_slice_by(fields_slice, |a, b| {
            let ra = a.raw(text);
            let rb = b.raw(text);
            let ka = ra.get(1..ra.len().saturating_sub(1)).unwrap_or(ra);
            let kb = rb.get(1..rb.len().saturating_sub(1)).unwrap_or(rb);
            ka.cmp(kb)
        });
    } else {
        let mut keyed: Vec<(Cow<'_, str>, bool, PreparedField)> =
            Vec::with_capacity(fields_slice.len());
        let mut any_fallback = false;
        for &field in fields_slice.iter() {
            let raw = field.raw(text);
            let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or(raw);
            let (key, is_fallback) = if !field.escaped {
                match std::str::from_utf8(inner) {
                    Ok(s) => (Cow::Borrowed(s), false),
                    Err(_) => (String::from_utf8_lossy(inner), true),
                }
            } else {
                match frame.cursor(field.key_bp).value() {
                    StandardJson::String(k) => match k.as_str() {
                        Ok(s) => (s, false),
                        Err(_) => (String::from_utf8_lossy(inner), true),
                    },
                    _ => {
                        return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                            frame.text,
                        ))
                        .into());
                    }
                }
            };
            any_fallback |= is_fallback;
            keyed.push((key, is_fallback, field));
        }
        succinctly::util::sort::sort_slice_by(&mut keyed, |a, b| a.0.cmp(&b.0));
        if any_fallback {
            for pair in keyed.windows(2) {
                if pair[0].0 == pair[1].0 && (pair[0].1 || pair[1].1) {
                    return Err(decode_failure_malformed("object key is ambiguous"));
                }
            }
        }
        for (dst, (_, _, field)) in fields_slice.iter_mut().zip(keyed) {
            *dst = field;
        }
    }
    Ok(())
}

/// Out-of-line `-S` object writer for `JqValue::Object` so the recursive
/// `print_json` frame stays small when `-S` is off.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn print_jq_object_sorted<'a, F, Out, Wrd>(
    out: &mut Out,
    obj: &succinctly::jq::ObjectMapOf<JqValue<'a, Wrd>>,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
    container_layout: &JsonContainerLayout<'_>,
    scratch: &mut Vec<PreparedField>,
    array_scratch: &mut Vec<(usize, usize)>,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
    Wrd: Clone + AsRef<[u64]>,
{
    let compact = config.compact;
    let mut sorted: Vec<(&str, &JqValue<'a, Wrd>)> = obj.iter().collect();
    succinctly::util::sort::sort_slice_by(&mut sorted, |a, b| a.0.cmp(b.0));
    write_json_container(
        out,
        sorted,
        obj.len(),
        (b'{', b'}'),
        container_layout,
        |out, (k, v)| {
            write_json_string_escaped(out, k, config.ascii_output)?;
            out.write_all(if compact { b":" } else { b": " })?;
            if let Some(span) = echoable_span(v, config, level + 1) {
                return Ok(out.write_all(span.as_bytes())?);
            }
            print_json(
                out,
                v,
                formatter,
                config,
                level + 1,
                scratch,
                array_scratch,
                None,
            )
        },
    )
}

/// Out-of-line `-S` object writer for `OwnedValue::Object` so the recursive
/// `print_owned_json` frame stays small when `-S` is off.
#[cold]
#[inline(never)]
fn print_owned_object_sorted<F, Out>(
    out: &mut Out,
    obj: &succinctly::jq::ObjectMapOf<OwnedValue>,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
    container_layout: &JsonContainerLayout<'_>,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
{
    let compact = config.compact;
    let mut sorted: Vec<(&str, &OwnedValue)> = obj.occurrences().collect();
    succinctly::util::sort::sort_slice_by(&mut sorted, |a, b| a.0.cmp(b.0));
    let count = sorted.len();
    write_json_container(
        out,
        sorted,
        count,
        (b'{', b'}'),
        container_layout,
        |out, (k, v)| {
            write_json_string_escaped(out, k, config.ascii_output)?;
            out.write_all(if compact { b":" } else { b": " })?;
            print_owned_json(out, v, formatter, config, level + 1)
        },
    )
}

/// Format a value as JSON.
pub(super) fn format_json(value: &OwnedValue, config: &OutputConfig) -> String {
    let json = format_json_text(value, config);
    if config.color_output {
        output::colorize_json(&json, &config.color_scheme)
    } else {
        json
    }
}

/// [`format_json`]'s text before it is colored: with `-C`, a NaN is
/// `NAN_COLOR_MARKER` rather than `null`, so it is only valid input to the
/// colorizer (#3413). Split out so a caller can color it in blocks (#5415).
pub(super) fn format_json_text(value: &OwnedValue, config: &OutputConfig) -> String {
    let opts = JsonFormatOpts {
        indent: if config.compact {
            ""
        } else {
            &config.indent_string
        },
        compact: config.compact,
        sort_keys: config.sort_keys,
        ascii: config.ascii_output,
        // #2852: `-S`/`-a`/`-C`/`-s` used to reformat a `NumberLiteral`
        // regardless of `--preserve-input`, disagreeing with `print_json`'s
        // `JqCompatFormatter`/`PreserveFormatter` split on the default `-c`
        // route; #2874 replaced the `(control_escape, jq_compat)` pair that
        // fix left behind with the one convention value both routes now read.
        convention: config.convention,
        // Only meaningful alongside `JsonConvention::Preserve` (see
        // `JsonFormatOpts::json_sourced`'s own doc comment) -- jq mode
        // never consults it.
        json_sourced: false,
        // Only meaningful when actually colorizing below (#3413) -- a NaN's
        // marker text is not valid JSON on its own, so it must never reach
        // the non-colorized branch.
        mark_nan_for_color: config.color_output,
    };
    output::format_json(value, &opts)
}
