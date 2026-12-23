//! Splitting JSON text into its top-level values.

use super::*;

/// [`split_json_values`], with a value the splitter accepts but jq's parser refuses (`[1 2]`,
/// `{1:2}`) taken as the malformed one (#4311): the spans before it, and its start. That is
/// where `get_inputs`' stream parse stops, so the read jq resumes at follows it. Validates
/// every span, so only the routes that resume past a parse error ask for it.
pub(crate) fn split_json_values_strict(bytes: &[u8]) -> (Vec<(usize, usize)>, Option<usize>) {
    let (mut spans, malformed) = split_json_values(bytes);
    match spans
        .iter()
        .position(|&(start, end)| span_is_refused_by_jq(&bytes[start..end]))
    {
        Some(bad) => {
            let start = spans[bad].0;
            spans.truncate(bad);
            (spans, Some(start))
        }
        None => (spans, malformed),
    }
}

/// Find the byte ranges of JSON values in a byte slice.
///
/// This is a simple heuristic that finds the boundaries of top-level JSON values
/// by tracking brace/bracket nesting and handling strings.
///
/// Returns `Err(offset)` -- the byte offset the unparseable value started at
/// -- for content it can't recognize as any JSON value shape (a truncated
/// container/string, or a byte that starts none of the recognized shapes),
/// rather than silently skipping it. An earlier version of this function
/// skipped to the next whitespace and kept going, so `{invalid}`/`[1,2,`
/// produced `{}`/no output at all instead of an error (#1171) -- real jq
/// itself stops at the first parse failure, not skip-and-continue.
pub(super) fn find_json_values(bytes: &[u8]) -> core::result::Result<Vec<(usize, usize)>, usize> {
    match split_json_values(bytes) {
        (values, None) => Ok(values),
        (_, Some(offset)) => Err(offset),
    }
}

/// What [`read_json_tail`] needs to know of the source it reads.
pub(super) struct TailContext<'a> {
    /// `--stream`: the documents are read as its events, and no position is kept for the depth limit.
    pub(super) stream: bool,
    /// Where the file starts in jq's input (#5497).
    pub(super) file_start: (usize, usize),
    pub(super) src: usize,
    pub(super) seam: &'a Seam,
    /// The bytes jq read, where the text is a substitution of them (#5964).
    pub(super) lossy: Option<&'a LossySource>,
    /// The stream ends in this source's last byte: it is the last file and no file after it
    /// failed to open (#6004).
    pub(super) ends_stream: bool,
    /// How many line breaks came before the text, which a lone source read in windows has dropped
    /// the front of (#7023); `file_start` is then where the text starts, not the file.
    pub(super) lines_before: usize,
    /// The read stops at the first fault (#8082): jq's reader model reads the rest of the input
    /// from the last sync point before it ([`model_read::enter_after_trigger`]), so what the reader
    /// would resume to read is read again there, and was all thrown away.
    pub(super) stop_at_fault: bool,
}

/// The eager reader of a JSON text from byte `offset` on (#4311): the documents it holds, each ending
/// at `ends` in `raw`, and the parse errors jq meets on the way, which it resumes after. They are
/// appended to `values`, `ends` and `resumed_errors`, each error counting the documents in `values`
/// before it.
///
/// #7967 (ADR-0018's #7963 amendment E1): everything through the first fault is jq's, and past it
/// the reader resumes where jq's next read starts, so the documents and faults after it come in jq's
/// order. Their positions are best effort: a segment past a fault starts at its real place in the
/// text, where jq's parser does not count the bytes it dropped (#5923 kept that count, and carried it
/// into the next file).
///
/// `first_fault` is set to where the value the first fault is met in starts, unless it is set
/// already: the earliest byte the reader model has to read again (ADR-0033 step 5, `model_read`).
pub(super) fn read_json_tail(
    raw: &str,
    mut offset: usize,
    cx: &TailContext,
    values: &mut Vec<OwnedValue>,
    ends: &mut Vec<usize>,
    resumed_errors: &mut Vec<(usize, TrailingParseError)>,
    first_fault: &mut Option<usize>,
) -> Result<()> {
    // #7931, #7934: jq's reads are counted over the bytes it read, not over the substitution.
    let mut faults = LineCounter::at_seam(raw.as_bytes(), cx.seam.clone()).reading(cx.lossy);
    faults.set_lines_before(cx.lines_before);
    // Where the last segment started and its place in jq's input, counted on from there.
    let mut place = (0, cx.file_start);
    let mut past_fault = false;
    loop {
        let mut segment = &raw[offset..];
        // #7470, #7611, #8399: past a fault, only through the next fault. Cutting `segment` (the
        // substituted UTF-8 text) bounds the prefix parse and splitter on `lossy` texts too, where
        // a trailing cut UTF-8 sequence otherwise left every resumed read walking to EOF; `read`
        // below still hands jq's parser model the original bytes from `offset` (stopping at its own
        // first fault), so the fault message and column remain jq's.
        if past_fault {
            segment = &segment[..fault_cut(segment.as_bytes(), cx.stream)];
        }
        #[cfg(test)]
        READ_JSON_TAIL_SEGMENT_BYTES.with(|n| n.set(n.get() + segment.len()));
        let seg_pos = (!cx.stream).then(|| {
            place = (
                offset,
                advance_source(place.1, raw.as_bytes(), cx.lossy, place.0..offset),
            );
            place.1
        });
        // The bytes jq read of this segment, where they are known.
        let read = cx.lossy.map(|lossy| {
            if offset == 0 {
                lossy.original.as_slice()
            } else {
                lossy.bytes(offset..raw.len())
            }
        });
        let seg_origin = seg_pos.map(|file| StreamOrigin {
            file,
            before: &[],
            read,
        });
        let (parsed, parse_error) = parse_json_stream_prefix(segment, seg_origin);
        let (spans, split_error) = split_json_values(segment.as_bytes());
        if spans.len() < parsed.len() {
            // patchcov: coverage tolerate reason="unreachable: the splitter is the more lenient of the two and the prefix parse materializes from its spans, so it cannot find fewer values -- the same internal-error guard as the non-resuming branch below (#1064), kept per segment (#4311)"
            return Err(anyhow::anyhow!(
                "internal error: the JSON splitter found {} values where the \
                 stream parse found {}",
                spans.len(),
                parsed.len()
            ));
            // patchcov: coverage end
        }
        let mut parsed = parsed;
        let start = parse_error.is_some().then(|| {
            offset
                + spans
                    .get(parsed.len())
                    .map(|&(start, _)| start)
                    .or(split_error)
                    .unwrap_or(segment.len())
        });
        // A number or literal the fault's own byte completes is
        // never read.
        if let (Some(start), Some(&(s, e))) = (
            start,
            parsed.len().checked_sub(1).and_then(|i| spans.get(i)),
        ) {
            if bare_token_lost_to_fault(raw.as_bytes(), (offset + s, offset + e), start, cx.stream)
            {
                parsed.pop();
            }
        }
        // #7947: past a fault jq's lexer starts the next read outside any string, which the
        // substitution of the whole text could not know: a quote the fault's read dropped puts the
        // text's strings out of step from there. A value read past a fault is substituted again
        // from the bytes jq read, from its own first byte, where jq's lexer is outside a string.
        // #7967 keeps this past the first fault: it decides the value, which the floor owes jq.
        if let (true, Some(lossy)) = (past_fault, cx.lossy) {
            for (value, &(s, e)) in parsed.iter_mut().zip(&spans) {
                let (vs, ve) = (offset + s, offset + e);
                if !lossy.changes(vs..ve) {
                    continue;
                }
                let fresh = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(
                    lossy.bytes(vs..ve),
                );
                if fresh.as_bytes() != &raw.as_bytes()[vs..ve] {
                    if let (mut again, None) = parse_json_stream_prefix(&fresh, None) {
                        if again.len() == 1 {
                            *value = again.pop().expect("one value");
                        }
                    }
                }
            }
        }
        let read = parsed.len();
        ends.extend(spans.iter().take(read).map(|&(_, end)| offset + end));
        values.extend(parsed);
        let (Some(error), Some(start)) = (parse_error, start) else {
            break;
        };
        first_fault.get_or_insert(start);
        let (detected, mut line, resume) =
            meet_fault(&mut faults, raw.as_bytes(), start, cx.stream);
        // #6004, #7810: a bare token straight before the last byte, an opener or a quote, completes
        // in the read that reaches the end, so jq names the fault `<unknown>`.
        if cx.ends_stream
            && !cx.stream
            && read
                .checked_sub(1)
                .and_then(|i| spans.get(i))
                .is_some_and(|&(s, e)| {
                    bare_token_before_final_opener(raw.as_bytes(), (offset + s, offset + e), start)
                })
            && final_read_holds_last_byte(raw.as_bytes(), cx.seam, cx.lossy)
        {
            line = UNKNOWN_LINE as usize;
        }
        // A fault met in bytes moved onto this file is in the read of the file they came from,
        // which is the file jq names for it (#6004).
        let fault_source = faults.moved_source(detected).unwrap_or(cx.src);
        resumed_errors.push((
            values.len(),
            TrailingParseError {
                error,
                source: u32::try_from(fault_source).unwrap_or(u32::MAX),
                line: line as u64,
                seq_warning: false,
                as_parse_error: false,
            },
        ));
        if cx.stop_at_fault {
            break;
        }
        past_fault = true;
        let mut next = resume;
        // #5990: the read this one's end leaves starts inside a replacement when
        // the share of moved bytes it ends is cut through the run the
        // substitution replaced (a character the next file does not complete).
        let mut inside_edit = cx
            .lossy
            .and_then(|lossy| cx.seam.raw_start_inside_edit(detected, resume, lossy))
            // #7934: or the read of this file's own bytes ends inside a replaced run.
            .or_else(|| {
                (detected < raw.len() && faults.moved_source(detected).is_none())
                    .then(|| faults.read_end_inside_edit(detected))
                    .flatten()
            });
        // A read that starts inside a character starts on a byte
        // no JSON token begins with: jq raises there too and
        // discards that read as well (`}` padded so the read ends
        // inside `é`, then ` 7\n8\n`, reads the error twice, then
        // `8`). The fault is the parser's own, read from the byte the read starts on (#5975), at
        // that byte's real place (#7967: best effort past the first fault).
        while next < raw.len() && (inside_edit.is_some() || !raw.is_char_boundary(next)) {
            let line = faults.line_at_read_of(next);
            let fault_source = faults.moved_source(next).unwrap_or(cx.src);
            let read = match (inside_edit.take(), cx.lossy) {
                (Some(raw_start), Some(lossy)) => &lossy.original[raw_start..],
                (None, Some(lossy)) => lossy.bytes(next..raw.len()),
                (_, None) => &raw.as_bytes()[next..],
            };
            let error = seg_pos
                .and_then(|at| {
                    let (line, column) = advance_source(at, raw.as_bytes(), cx.lossy, offset..next);
                    jq::jq_stream_fault([read], line, column)
                })
                .map_or_else(|| EvalError::new("Invalid JSON text"), EvalError::new);
            resumed_errors.push((
                values.len(),
                TrailingParseError {
                    error,
                    source: u32::try_from(fault_source).unwrap_or(u32::MAX),
                    line: line as u64,
                    seq_warning: false,
                    as_parse_error: false,
                },
            ));
            next = faults.read_end(next);
        }
        if next >= raw.len() {
            break;
        }
        offset = next;
    }
    Ok(())
}

/// The documents of `bytes` from `from` that are objects or arrays of plain RFC 8259 text
/// ([`jq::plain_value_end`]), up to the first that is not, and where the next document (or the
/// white space before it) starts. Stops, as [`split_json_values_until`] does, after the first that
/// ends at `stop_at` or later, which the flag says (#7260).
///
/// Each is the span that splitter finds for it and that serde reads, so [`lazy_json_scan_chunk`]
/// checks only the documents after these with the two.
pub(super) fn plain_container_prefix(
    raw: &str,
    from: usize,
    stop_at: usize,
) -> (Vec<(usize, usize)>, usize, bool) {
    let bytes = raw.as_bytes();
    let mut spans = spans_with_room(stop_at.min(bytes.len()).saturating_sub(from));
    let mut pos = from;
    loop {
        let mut start = pos;
        while matches!(bytes.get(start), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            start += 1;
        }
        if !matches!(bytes.get(start), Some(b'{' | b'[')) {
            return (spans, pos, false);
        }
        let Some(end) = jq::plain_value_end(raw, start) else {
            return (spans, pos, false);
        };
        spans.push((start, end));
        pos = end;
        if end >= stop_at {
            return (spans, pos, true);
        }
    }
}

/// [`find_json_values`] without discarding what it found before a failure:
/// every value span up to the first unrecognizable one, and that one's start
/// offset if there was one.
///
/// jq's parser is incremental, so a malformed *later* value cannot retract
/// the ones before it: `printf '{"ok":1}\n[1,2,' | jq -c .` prints
/// `{"ok":1}` and then reports the parse error (#2961). The callers that
/// emit values use this to do the same; the scan itself is unchanged, so the
/// hot input path does exactly the work it did before.
pub(super) fn split_json_values(bytes: &[u8]) -> (Vec<(usize, usize)>, Option<usize>) {
    let mut values = Vec::new();
    let mut pos = 0;

    while pos < bytes.len() {
        // Skip whitespace: space, tab, LF and CR only, as jq's lexer does; a form feed starts a
        // token no value can begin with (#5650).
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let start = pos;

        match scan_one_json_token(bytes, pos) {
            // jq's lexer takes the whole run of bytes up to a boundary as one token, so a
            // number directly followed by another token byte (`23null`, `1true`, `0x`) is one
            // malformed token, not two values (#4358). (A keyword is already whole-run:
            // `find_literal_end`.) A container or string needs no boundary after it (`[1]2`,
            // `"a"2` are two values). `--seq`'s scanner shares `scan_one_json_token` and keeps the
            // old splitting; its records are RS-delimited.
            Some(end)
                if !matches!(bytes[start], b'{' | b'[' | b'"')
                    && bytes.get(end).is_some_and(|&b| !is_jq_token_boundary(b)) =>
            {
                return (values, Some(start));
            }
            Some(end) => {
                values.push((start, end));
                pos = end;
            }
            None => return (values, Some(start)),
        }
    }

    (values, None)
}

/// An empty vector with room for the documents of `chunk_bytes` of small ones (a chunk of 64-byte
/// documents fills it), so that the small chunks the lazy scan starts on do not grow it by doubling
/// (#7264). Out of line on purpose: written in the splitter's own body it moved the register
/// allocation of its byte loop (`lazy_json_scan_chunk`, which inlines the splitter, 1,993 to 2,081 bytes
/// and +8% of its instructions, about 1.2 per byte of string and container text), where a call keeps the
/// loop as it was (1,972 bytes, +0.04% inclusive).
#[inline(never)]
fn spans_with_room(chunk_bytes: usize) -> Vec<(usize, usize)> {
    Vec::with_capacity((chunk_bytes / 64).min(1 << 13))
}

/// [`split_json_values`] from `from`, which stops after the first value that ends at `stop_at` or
/// later and that jq reads whatever follows it: a string or container, or a number or literal
/// followed by white space. A number or literal directly followed by another byte is read with it
/// (the byte may be the fault that completes it). The flag says the stop was made, with the text
/// not yet at its end (#5856).
pub(super) fn split_json_values_until(
    bytes: &[u8],
    from: usize,
    stop_at: usize,
) -> (Vec<(usize, usize)>, Option<usize>, bool) {
    let mut values = spans_with_room(stop_at.min(bytes.len()).saturating_sub(from));
    let mut pos = from;

    while pos < bytes.len() {
        // Skip whitespace: space, tab, LF and CR only, as jq's lexer does; a form feed starts a
        // token no value can begin with (#5650).
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let start = pos;

        match scan_one_json_token(bytes, pos) {
            // jq's lexer takes the whole run of bytes up to a boundary as one token, so a
            // number directly followed by another token byte (`23null`, `1true`, `0x`) is one
            // malformed token, not two values (#4358). (A keyword is already whole-run:
            // `find_literal_end`.) A container or string needs no boundary after it (`[1]2`,
            // `"a"2` are two values). `--seq`'s scanner shares `scan_one_json_token` and keeps the
            // old splitting; its records are RS-delimited.
            Some(end)
                if !matches!(bytes[start], b'{' | b'[' | b'"')
                    && bytes.get(end).is_some_and(|&b| !is_jq_token_boundary(b)) =>
            {
                return (values, Some(start), false);
            }
            Some(end) => {
                values.push((start, end));
                pos = end;
                if end >= stop_at
                    && (matches!(bytes[start], b'{' | b'[' | b'"')
                        || bytes
                            .get(end)
                            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r')))
                {
                    return (values, None, true);
                }
            }
            None => return (values, Some(start), false),
        }
    }

    (values, None, false)
}

/// Whether `b` ends a bare token in jq's lexer: space, tab, CR, LF and `"[{,:]}` (`jv_parse.c`;
/// a form feed is part of the run, not whitespace). The one definition the splitter and the
/// open-tail search ([`token_runs_to_end`]) share.
pub(super) fn is_jq_token_boundary(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'[' | b'{' | b',' | b':' | b']' | b'}'
    )
}

/// Where the JSON token starting at `pos` ends, or `None` if no token can
/// start there.
///
/// Extracted from [`find_json_values`] so `--seq`'s own lenient scanner
/// (#1723) can ask the identical per-token question without a second copy of
/// this dispatch drifting from it.
///
/// "Ends" is *mostly* structural rather than a validity verdict:
/// `{"a":1 xyz}` scans as one token because its braces match, and only
/// validation rejects it. Keeping the two separate is what lets the `--seq`
/// caller reject a whole record without ever reading a value out of the
/// middle of a malformed one.
///
/// Two arms are deliberate exceptions, both because the scan that finds the
/// token's end is already the scan that would validate it, so splitting them
/// would cost a second pass for nothing: `number_literal_end` rejects a
/// number-*shaped* span that is not a number (`-e5`, `1e`), and
/// `string_literal_end` rejects a string holding a raw `U+0000`-`U+001F`
/// (#2878). Both were verified not to move `--seq`, whose own validity
/// question (`seq_value_is_valid`) already rejected these inputs -- so the
/// two routes still agree, they just now agree earlier.
fn scan_one_json_token(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes[pos] {
        // Object or array - find matching close
        // Object or array. The walk (`container_end`, #4177) is
        // `#[inline(never)]` in the library for the reason this call site
        // once had its own wrapper (#3350): inlined here, LLVM's ARM64
        // allocator spilled its state to the stack inside the splitter.
        b'{' | b'[' => succinctly::json::light::container_end(bytes, pos),
        // String. `string_literal_end` (shared with `light.rs`, same
        // one-validated-implementation reasoning as `number_literal_end`
        // below) both finds the end of and validates the token: it rejects
        // a raw, unescaped control character `U+0000`-`U+001F` outright,
        // matching real jq on every input path, while still accepting
        // `0x7F` the way jq's own signed-char check does (#2878).
        b'"' => succinctly::json::light::string_literal_end(bytes, pos),
        // true, false, null. Only `t…`, `f…` and `nu…` take the keyword
        // path -- jq's own `check_literal` (`jv_parse.c`) reads exactly
        // that, and sends a bare `n` to its number parser, which is how
        // `nan` and `nan12` are numbers there (#2877; `jq_seq_reader.rs`
        // models the same split for `--seq`).
        b't' | b'f' => find_literal_end(bytes, pos),
        b'n' if bytes.get(pos + 1) == Some(&b'u') => find_literal_end(bytes, pos),
        // Number. `jq_number_token_end` (shared with `light.rs`'s own
        // materializer, #1171 review -- one validated implementation
        // instead of independently-maintained copies) both finds the
        // end of and validates the token: a `.` is accepted as a
        // leading byte when at least one digit follows (`.5` -> `0.5`,
        // matching real jq's own leniency beyond strict JSON), a leading
        // `+` is peeled like `-`, decNumber's special words (`nan`,
        // `sNaN12`, `-Infinity`, `inf`) are numbers (#2877), and a byte
        // sequence that only *looks* number-shaped (`-e5`, `1e`, a bare
        // `.`, `nanx`, `+-1`) is rejected outright rather than silently
        // accepted as a truncated or zero-length span.
        b'+' | b'-' | b'.' | b'0'..=b'9' | b'n' | b'N' | b'i' | b'I' | b's' | b'S' => {
            succinctly::json::light::jq_number_token_end(bytes, pos)
        }
        _ => None,
    }
}

/// Find the end of a literal (true, false, null) starting at `pos`.
/// Where a `true`/`false`/`null` keyword token starting at `pos` ends, under
/// jq 1.7.1's own reader, for the **top-level document splitter** (#3035).
///
/// The answer is [`succinctly::json::light::keyword_span`]'s whole-token
/// rule: the *entire* run up to jq's literal boundary
/// (`jq_literal_run_end` -- whitespace and `"[{,:]}`) must be exactly the
/// keyword. Anything else -- a longer token (`null1`, `truex`, `nully`, a
/// punctuation-suffixed `null-`, `true!`) or a truncated one (`nul`,
/// `tru`, `fals`) -- returns `None`, so the splitter does not carve a valid
/// `null` out of the middle of a token jq reports `Invalid literal` for, the
/// way an alphabetic-only run used to split `null1` into `null` + `1`.
fn find_literal_end(bytes: &[u8], pos: usize) -> Option<usize> {
    let kw: &[u8] = match bytes.get(pos) {
        Some(b't') => b"true",
        Some(b'f') => b"false",
        Some(b'n') => b"null",
        _ => return None,
    };
    succinctly::json::light::keyword_span(bytes, pos, kw)
}
