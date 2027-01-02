//! Cutting an input into documents or top-level values, and resolving its format.

use super::*;

/// Where [`split_json_values`] cut a `-p json` input, and where it stopped.
pub(super) struct JsonValueSplit {
    /// `(start, end)` of each top-level value, in order.
    pub(super) pieces: Vec<(usize, usize)>,
    /// The offset of the first byte that does not start a value (or whose value never ends), of a
    /// second separator before one value, or of a separator with no value behind it (#8712);
    /// `None` when the whole input was consumed.
    pub(super) stopped_at: Option<usize>,
}

impl JsonValueSplit {
    /// Whether a `,` or `:` stands in front of the first value, which yq skips and the
    /// single-value parse does not (#8712).
    pub(super) fn leads_with_separator(&self, bytes: &[u8]) -> bool {
        self.pieces
            .first()
            .is_some_and(|&(start, _)| bytes[..start].iter().any(|b| matches!(b, b',' | b':')))
    }
}

/// Cuts a `-p json` input into its top-level values (#2839).
///
/// Real yq reads JSON with a decoder it calls until the input is drained, so `1 2`,
/// `{"a":1}{"a":2}`, `[1][2]` and even `true: 1` / `1,2` are two values each, and the filter runs on
/// each. A separator is whatever sits between two values; only whitespace and at most one `,` or `:`
/// before each value are skipped here (a second one, or one with no value behind it, is an error in
/// yq, #8712), anything else stops the cut. Containers and strings are cut by bracket and string depth, a
/// bare token must be a JSON literal, and each piece is meant to be re-read by the strict JSON
/// parser, which rejects a malformed one.
pub(super) fn split_json_values(bytes: &[u8]) -> JsonValueSplit {
    let stop = |pieces, at| JsonValueSplit {
        pieces,
        stopped_at: Some(at),
    };
    let mut pieces = Vec::new();
    let mut i = 0usize;
    // Where the `,` or `:` waiting for its value is.
    let mut separator = None;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' => {
                i += 1;
                continue;
            }
            b',' | b':' => {
                if separator.is_some() {
                    return stop(pieces, i);
                }
                separator = Some(i);
                i += 1;
                continue;
            }
            _ => separator = None,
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
        stopped_at: separator,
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
    /// The error that ended an input after at least one good document: a bad value in a `-p json`
    /// stream (#2839), or a later YAML document that does not parse (#8907). Real yq prints what
    /// it decoded before the bad one and then fails, so the good prefix is evaluated normally and
    /// [`run_yq`] reports this once it is done.
    pub(super) static STREAM_TAIL_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    /// The error of a file that could not be read after files that were (#9173), held by
    /// `gather_input_sources` until the run has evaluated the files before it
    /// ([`report_unreadable_file_after`]).
    pub(super) static UNREADABLE_FILE_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Once the files before an unreadable one are evaluated, the failure to read it is the run's
/// error, unless the run already ended: yq stops reading at an error the program raised (#2810)
/// or a `halt`, and at an earlier file that did not parse.
pub(super) fn report_unreadable_file_after(sink: &ErrorSink) {
    let Some(message) = UNREADABLE_FILE_ERROR.with(|e| e.borrow_mut().take()) else {
        return;
    };
    if sink.halted().is_none() && !sink.ends_run_since(0) && !stream_tail_error_pending() {
        STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = Some(message));
    }
}

/// Forgets a pending bad input: the run ended before reading that far.
pub(super) fn drop_stream_tail_error() {
    STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = None);
}

/// Whether an earlier file ended in a bad value or document, which stops yq from reading further.
pub(super) fn stream_tail_error_pending() -> bool {
    STREAM_TAIL_ERROR.with(|e| e.borrow().is_some())
}

/// A file that cannot be evaluated after files that were (#9173): yq prints what the files before
/// it produced and then fails, so the error waits in [`STREAM_TAIL_ERROR`] for [`run_yq`] to
/// report once they are out, and the caller stops reading. The first file's error is returned,
/// there being nothing to print before it. `file` names the input in a parse error that does not.
pub(super) fn defer_later_file_error(
    error: anyhow::Error,
    file: Option<&str>,
    earlier_files: bool,
) -> Result<()> {
    if !earlier_files {
        return Err(error);
    }
    let message = format!("{error:#}");
    let message = match (file, message.strip_prefix("YAML parse error: ")) {
        (Some(file), Some(rest)) => format!("YAML parse error in {file}: {rest}"),
        _ => message,
    };
    STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = Some(message));
    Ok(())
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
    let message = match pieces.get(good) {
        Some(&(start, end)) => {
            let reason = YamlIndex::build_json_sourced(&bytes[start..end])
                .err()
                .map_or_else(String::new, |e| format!(": {e}"));
            format!("invalid value at byte offset {start}{reason}")
        }
        // Every value is good, so the trouble is behind them. The single-value parse's own
        // complaint names it better than an offset.
        None => match (plain_error, split.stopped_at) {
            (Some(error), _) => error.to_owned(),
            (None, Some(at)) => format!("unexpected content at byte offset {at}"),
            (None, None) => return None,
        },
    };
    Some((index, prefix, message))
}

/// `bytes` from its first byte that is not ASCII whitespace.
fn without_leading_space(bytes: &[u8]) -> &[u8] {
    let space = bytes.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &bytes[space..]
}

/// Splits a line that starts with a `---` or `...` marker from the text after the marker.
fn split_marker_line(line: &[u8]) -> (bool, &[u8]) {
    match line.get(..3) {
        Some(b"---" | b"...") if line.get(3).is_none_or(u8::is_ascii_whitespace) => {
            (true, &line[3..])
        }
        _ => (false, line),
    }
}

/// The lengths a YAML input can be cut to between documents: the start of each `---` or `...` line
/// that has some document's text before it. A `---` straight after a `...` is the same boundary.
pub(super) fn document_cuts(bytes: &[u8]) -> Vec<usize> {
    let mut cuts = Vec::new();
    let mut has_content = false;
    let mut after_document_end = false;
    let mut start = 0;
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        let (marker, rest) = split_marker_line(line);
        if marker && has_content && !(after_document_end && line.starts_with(b"---")) {
            cuts.push(start);
        }
        let text = without_leading_space(rest);
        let blank =
            text.is_empty() || text.starts_with(b"#") || (!marker && line.starts_with(b"%"));
        if marker {
            after_document_end = line.starts_with(b"...");
        } else if !blank {
            after_document_end = false;
        }
        has_content |= !blank;
        start += line.len();
    }
    cuts
}

/// How far yq's scanner reads `bytes` before failing on `error`, when it is the scanner that
/// fails: an error its parser or composer raises, on tokens already scanned, has no such place.
fn scanner_error_offset(bytes: &[u8], error: &succinctly::yaml::YamlError) -> Option<usize> {
    use succinctly::yaml::YamlError;
    match *error {
        YamlError::TabIndentation { offset, .. }
        | YamlError::CollectionOnMarkerLine { offset, .. }
        | YamlError::InvalidAnchorName { offset, .. }
        | YamlError::KeyWithoutValue { offset, .. } => Some(offset),
        // An undeclared handle is a whole token: the parser refuses it.
        YamlError::InvalidTag { offset, reason } => {
            (!reason.contains("undefined tag handle")).then_some(offset)
        }
        YamlError::UnclosedQuote { start_offset, .. } => Some(start_offset),
        // A second value on a key's line is a token yq scans before it fails.
        YamlError::UnexpectedCharacter {
            offset,
            char,
            context: "mapping values are not allowed in this context",
        } if !matches!(char, ':' | '@' | '`') => {
            let rest = bytes.get(offset..)?;
            let line = rest.iter().position(|&b| b == b'\n');
            Some(offset + line.map_or(rest.len(), |end| end + 1))
        }
        YamlError::UnexpectedCharacter {
            offset, context, ..
        } => {
            let from_the_parser = [
                "node content",
                "<document start>",
                "expected key",
                "expected value",
                "'-' indicator",
                "expected ','",
                "expected ':'",
                "closing delimiter",
                // A directive error is raised by yq's parser, on tokens already scanned.
                "found duplicate %YAML directive",
                "found incompatible YAML document",
                "found duplicate %TAG directive",
            ]
            .iter()
            .any(|text| context.contains(text));
            (!from_the_parser).then_some(offset)
        }
        _ => None,
    }
}

/// Whether two tokens scan in `text`, which runs from just after a document marker to where the
/// scanner fails. yq's YAML library reads two tokens past the marker before it ends the document
/// above it (#8907), so with fewer that document is never printed. `text` scans, so this only
/// has to find where its tokens end.
pub(super) fn two_tokens_scan(text: &[u8]) -> bool {
    let blank = |i: usize| text.get(i).is_none_or(u8::is_ascii_whitespace);
    let line_end = |i: usize| {
        text[i..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|n| i + n + 1)
    };
    let marker_at = |i: usize| {
        (i == 0 || text[i - 1] == b'\n')
            && (text[i..].starts_with(b"---") || text[i..].starts_with(b"..."))
            && blank(i + 3)
    };
    let (mut tokens, mut flow, mut i) = (0, 0usize, 0);
    while i < text.len() && tokens < 2 {
        match text[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'#' => i = line_end(i).unwrap_or(text.len()),
            _ if marker_at(i) => {
                tokens += 1;
                i += 3;
            }
            b'[' | b'{' => {
                tokens += 1;
                flow += 1;
                i += 1;
            }
            b']' | b'}' | b',' => {
                tokens += 1;
                flow = flow.saturating_sub(usize::from(text[i] != b','));
                i += 1;
            }
            // A block entry or a key also opens a block collection, and a `:` has a key.
            b'-' | b'?' | b':' if blank(i + 1) => {
                tokens += 2;
                i += 1;
            }
            b'&' | b'*' | b'!' => {
                i += text[i..]
                    .iter()
                    .position(|&b| b.is_ascii_whitespace() || (flow > 0 && b"[]{},".contains(&b)))
                    .unwrap_or(text.len() - i);
                tokens += usize::from(i < text.len());
            }
            quote @ (b'"' | b'\'') => {
                let mut end = i + 1;
                while end < text.len() {
                    if quote == b'"' && text[end] == b'\\' {
                        end += 2;
                    } else if text[end] != quote {
                        end += 1;
                    } else if quote == b'\'' && text.get(end + 1) == Some(&quote) {
                        end += 2;
                    } else {
                        break;
                    }
                }
                if end >= text.len() {
                    break;
                }
                tokens += 1;
                i = end + 1;
            }
            b'|' | b'>' if flow == 0 => {
                let Some(mut end) = line_end(i) else { break };
                while matches!(text.get(end), Some(b' ' | b'\n' | b'\r')) {
                    end = line_end(end).unwrap_or(text.len());
                }
                tokens += 1;
                i = end;
            }
            b'%' => {
                let Some(end) = line_end(i) else { break };
                tokens += 1;
                i = end;
            }
            // A plain scalar, which goes on over the lines that follow it.
            _ => {
                i += 1;
                while i < text.len() {
                    let ends = match text[i] {
                        b':' => blank(i + 1),
                        b'#' => text[i - 1].is_ascii_whitespace(),
                        b'[' | b']' | b'{' | b'}' | b',' => flow > 0,
                        _ => marker_at(i),
                    };
                    if ends {
                        break;
                    }
                    i += 1;
                }
                tokens += 1;
            }
        }
    }
    tokens >= 2
}

/// How much of a YAML input whose parse failed with `error` yq still evaluates (#8907): the
/// documents before the failing one, or `None` when it prints nothing.
fn documents_before_error(
    bytes: &[u8],
    error: &succinctly::yaml::YamlError,
    parses: impl Fn(&[u8]) -> bool,
) -> Option<usize> {
    use succinctly::yaml::YamlError;
    // yq's reader refuses these ahead of its parser.
    if matches!(
        error,
        YamlError::ControlCharacter { .. } | YamlError::InvalidUtf8 { .. }
    ) {
        return None;
    }
    let mut cuts = document_cuts(bytes);
    if let YamlError::UnexpectedCharacter {
        offset, context, ..
    } = *error
    {
        // A marker the error is at, or that comes after it, finishes no document.
        cuts.retain(|&cut| cut < offset);
        // Past a `...`, yq reads an indented `---` as a scalar, and fails on a `:` the line
        // after it brings into that scalar.
        let mut lines = bytes
            .get(offset..)
            .unwrap_or_default()
            .split(|&b| b == b'\n');
        if context.contains("<document start>")
            && lines.next().is_some_and(|line| {
                line.starts_with(b" ") && without_leading_space(line).starts_with(b"---")
            })
            && lines.next().is_some_and(|line| line.contains(&b':'))
        {
            return None;
        }
    }
    // A prefix parses only if every document in it does, so this is a binary search.
    let mut last = cuts
        .partition_point(|&cut| parses(&bytes[..cut]))
        .checked_sub(1)?;
    if let Some(offset) = scanner_error_offset(bytes, error) {
        while !two_tokens_scan(bytes.get(cuts[last] + 3..offset).unwrap_or_default()) {
            last = last.checked_sub(1)?;
        }
    }
    Some(cuts[last])
}

/// [`build_yq_source_with_controls`] for a run that prints each document as it reads it: when a
/// later document does not parse, the index is over the documents before it, whose length is
/// returned with it, and the error waits in [`STREAM_TAIL_ERROR`] to be reported after them
/// (#8907), as yq does. `file` names the input in that report.
pub(super) fn build_yq_documents(
    bytes: &[u8],
    had_bom: bool,
    controls_no_head: bool,
    file: Option<&str>,
) -> Result<(YamlIndex<Vec<u64>>, usize), succinctly::yaml::YamlError> {
    let build = |bytes: &[u8]| build_yq_source_with_controls(bytes, had_bom, controls_no_head);
    let error = match build(bytes) {
        Ok(index) => return Ok((index, bytes.len())),
        Err(error) => error,
    };
    // A transcoded input is one document.
    if transcoded_input().is_some() {
        return Err(error);
    }
    let Some(len) = documents_before_error(bytes, &error, |prefix| build(prefix).is_ok()) else {
        return Err(error);
    };
    let index = build(&bytes[..len])?;
    let place = file.map_or_else(String::new, |file| format!(" in {file}"));
    STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = Some(format!("YAML parse error{place}: {error}")));
    Ok((index, len))
}

/// [`YamlIndex::build_json_sourced`], reading several top-level values as several documents
/// (#2839). When the input was rewritten, the second element is the stream the index addresses;
/// the caller must evaluate against it instead of `bytes`.
///
/// A stream that turns bad after a good value is cut there, and the error is left for
/// [`run_yq`] to report after the good values have been evaluated -- see
/// [`STREAM_TAIL_ERROR`].
pub(super) fn build_json_sourced_streaming(
    bytes: &[u8],
) -> Result<(YamlIndex, Option<Vec<u8>>), succinctly::yaml::YamlError> {
    let salvage = |split: &JsonValueSplit, plain_error: Option<&str>| {
        salvage_json_value_prefix(bytes, split, plain_error).map(|(index, prefix, message)| {
            STREAM_TAIL_ERROR
                .with(|e| *e.borrow_mut() = Some(format!("YAML parse error: {message}")));
            (index, Some(prefix))
        })
    };
    let try_stream = |split: &JsonValueSplit| {
        (split.stopped_at.is_none()
            && (split.pieces.len() > 1 || split.leads_with_separator(bytes)))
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
    // Whether something other than a JSON value follows the last one that was cut.
    let mut stopped = false;
    if !opens_container {
        let split = split_json_values(bytes);
        stopped = split.stopped_at.is_some();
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
    // #9134: the grammar reads a comment, a `---` or `...` line and a `%` directive around the
    // values as YAML, and JSON has none of them. The markers are its own (`join_json_values` writes
    // them), so the text as the user gave it is checked here.
    let refused = match YamlIndex::build_json_sourced(bytes) {
        Ok(index) if !stopped && (!opens_container || is_one_json_container(&index, bytes)) => {
            return Ok((index, None));
        }
        Ok(_) => None,
        Err(e) => Some(e),
    };
    let split = split_json_values(bytes);
    if let Some(found) = try_stream(&split) {
        return Ok(found);
    }
    // #9167: one value and nothing but JSON whitespace after it (`{"a":1}` / `⇥`): the text
    // read as YAML fails on the tab on its own line, which a JSON decoder takes as space.
    if let (true, [(start, end)]) = (split.stopped_at.is_none(), split.pieces.as_slice()) {
        if let Ok(index) = YamlIndex::build_json_sourced(&bytes[*start..*end]) {
            return Ok((index, Some(bytes[*start..*end].to_vec())));
        }
    }
    let e = refused.unwrap_or_else(|| {
        let offset = split.stopped_at.unwrap_or(0);
        succinctly::yaml::YamlError::UnexpectedCharacter {
            offset,
            char: succinctly::text::utf8::decode_char_at(bytes, offset),
            context: "not a valid JSON value",
        }
    });
    if !split.pieces.is_empty() {
        if let Some(found) = salvage(&split, Some(&e.to_string())) {
            return Ok(found);
        }
    }
    Err(e)
}

/// Whether `bytes`, whose first value is a `{` or `[` one, is that value and JSON whitespace
/// (#9134). The index marks a collection's closing bracket, so the text is not scanned again: its
/// last byte that is not a blank is a marked one only if no comment, marker or directive follows.
fn is_one_json_container(index: &YamlIndex, bytes: &[u8]) -> bool {
    let YamlValue::Sequence(docs) = index.root(bytes).value() else {
        return false;
    };
    docs.uncons_cursor()
        .is_some_and(|(_, rest)| rest.is_empty())
        && bytes
            .iter()
            .rposition(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            .is_some_and(|last| index.ib()[last / 64] >> (last % 64) & 1 == 1)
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
pub(super) fn yaml_validate_guard(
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

/// Why a run under `-p auto` cannot read a first file of this name (#10230). yq picks a decoder
/// from these extensions that is not here, and reading the file as YAML instead made `-i` join the
/// lines of a script or rewrite a program. yq has no shell decoder either, so that message is its
/// own; it does read HCL (`h`, `tf`) and Lua (`l`), which `-p yaml` overrides as there.
pub(super) fn unreadable_extension(file: &str) -> Option<String> {
    let extension = lowercase_extension(file)?;
    let language = match extension.as_str() {
        "sh" | "shell" | "s" => return Some(format!("no support for {extension} input format")),
        "hcl" | "h" | "tf" => "hcl",
        "lua" | "l" => "lua",
        _ => return None,
    };
    Some(format!(
        "no support for {language} input format; pass -p yaml to read the file as YAML"
    ))
}

/// yq's `FormatStringFromFilename` (#6925): Go's `filepath.Ext`, the text after the last `.` of
/// the name's final component (a name that starts with its only dot included: `.json` is `json`),
/// lowercased, when there is any.
pub(super) fn lowercase_extension(file: &str) -> Option<String> {
    let name = file.rsplit(std::path::is_separator).next()?;
    let (_, extension) = name.rsplit_once('.')?;
    (!extension.is_empty()).then(|| extension.to_lowercase())
}

/// Get effective input format, resolving Auto to a specific format.
pub(super) fn resolve_input_format(format: InputFormat, path: Option<&Path>) -> InputFormat {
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
pub(super) fn resolve_run_input_format(format: InputFormat, files: &[String]) -> InputFormat {
    resolve_input_format(format, files.first().map(|f| Path::new(f.as_str())))
}
