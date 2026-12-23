//! Parsing input text to values: `--slurp`, `--argjson`, `--seq` and `-R`.

use super::*;

/// Why [`slurp_documents`] could not produce a document.
pub(super) enum SlurpFailure {
    /// `--validate` rejected a file; its report is already printed. The exit
    /// code to leave with.
    Validation(i32),
    /// A file's splitter gave up (a truncated container, a byte that starts
    /// no token): the stream cannot be slurped. Carries jq's own parse error for it (#5555),
    /// when its parser stops there too.
    Unsplittable(Option<String>),
    /// jq's parse-depth limit refuses the document the splitter gave up on, before the fault it
    /// stopped at (#5497). Carries jq's own parse error for it, with the position of the bracket
    /// it refuses (#6628), when the stream can be read again to place it.
    DepthLimit(Option<String>),
}

/// What [`slurp_documents`] hands the lazy per-document loop (#2847).
pub(super) struct SlurpedInput {
    /// `[`, every top-level value's own bytes joined by `,`, `]`.
    pub(super) combined: Vec<u8>,
    /// Index of the last source on the command line (0 for stdin).
    pub(super) last_source: usize,
    /// The last source's own newline count at EOF, the line jq's `(at ...)`
    /// marker names for a value slurped out of the whole stream (#1520).
    pub(super) eof_line: usize,
}

/// The bytes of the regular file `path`, read again, or `None` when it cannot be (#6628): a named
/// pipe, a socket or a device gives its bytes once, and opening it again waits for a writer that is
/// not coming. A message that needs the re-read is then left as the run found it.
///
/// Two more read again (#7444). The null device (any path to it) gave nothing and gives nothing
/// again. And a regular file is read from its start by position, because a path naming a held
/// descriptor (`/dev/fd/N`, `/dev/stdin`) can open as that descriptor (macOS duplicates it), whose
/// offset the run's own read left at the end, so a plain read would see nothing. A positional read
/// neither uses nor moves that offset.
pub(super) fn read_again(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if is_dev_null(&meta) {
        return Some(Vec::new());
    }
    if !meta.is_file() {
        return None;
    }
    read_from_start(&std::fs::File::open(path).ok()?)
}

/// Whether `meta` is that of the null device.
#[cfg(unix)]
fn is_dev_null(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    meta.file_type().is_char_device()
        && std::fs::metadata("/dev/null").is_ok_and(|null| null.rdev() == meta.rdev())
}

#[cfg(not(unix))]
fn is_dev_null(_: &std::fs::Metadata) -> bool {
    false
}

/// Every byte of the regular file `file` from offset 0, read by position (see [`read_again`]).
#[cfg(unix)]
fn read_from_start(file: &std::fs::File) -> Option<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let mut bytes = Vec::with_capacity(file.metadata().ok()?.len().try_into().unwrap_or(0));
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match file.read_at(&mut chunk, bytes.len() as u64) {
            Ok(0) => return Some(bytes),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

#[cfg(not(unix))]
fn read_from_start(mut file: &std::fs::File) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok().map(|_| bytes)
}

/// jq's parse error for a `--slurp` stream the splitter gave up on in `raw`, file `idx` of `files`
/// (#5555), or `None` when jq's parser reads it all.
///
/// A value the splitter delimits can hold a fault ahead of the one it stopped at, in this file or
/// an earlier one, so the stream is read again from its start. The earlier files' buffers are
/// gone by now, so they are read from disk; stdin is one source, and `raw` is all of it. A file
/// that cannot be read again leaves jq's parser to start at this file, where `origin` places it.
pub(super) fn slurp_fault(
    files: &[PathBuf],
    idx: usize,
    raw: &[u8],
    origin: (usize, usize),
) -> Option<String> {
    let earlier: Option<Vec<Vec<u8>>> = files.get(..=idx).and_then(|files| {
        files
            .iter()
            // A `-` is stdin, which cannot be read again (and not a file of that name).
            .map(|path| (!is_stdin_dash(path)).then(|| read_again(path)).flatten())
            .collect()
    });
    match earlier {
        Some(mut all) if idx > 0 => {
            strip_leading_json_bom(all.iter_mut());
            jq::jq_stream_fault(all.iter().map(Vec::as_slice), 1, 0)
        }
        _ => jq::jq_stream_fault([raw], origin.0, origin.1),
    }
}

/// jq's parse error for the stream `files` hold, read again from disk one file at a time, or
/// `None` when jq's parser reads it all or a file cannot be read again (#5576). Stdin has no file
/// to read again, so a stream slurped from it keeps the evaluator's own wording.
///
/// Each file is read as the default route reads it, a BOM skipped at the front of the stream, and
/// counted as the bytes it holds, an invalid one included, so the position is the one a stream
/// that was not slurped names.
pub(super) fn reread_stream_fault(files: &[PathBuf]) -> Option<String> {
    let mut unreadable = false;
    // The bytes as read, not as substituted: jq's parser counts those (#5964).
    let mut raws = files.iter().map_while(|path| {
        let raw = if is_stdin_dash(path) {
            None
        } else {
            read_again(path)
        };
        unreadable |= raw.is_none();
        raw
    });
    // The mark at the front may be cut across the first files with bytes (#7566): the files that
    // hold the stream's first three bytes settle it.
    let mut front: Vec<Vec<u8>> = Vec::new();
    while front.iter().map(Vec::len).sum::<usize>() < crate::cli::front_matter::UTF8_BOM.len() {
        let Some(raw) = raws.next() else { break };
        front.push(raw);
    }
    strip_leading_json_bom(front.iter_mut());
    let fault = jq::jq_stream_fault(front.into_iter().chain(raws), 1, 0);
    (!unreadable).then_some(fault).flatten()
}

/// Join every top-level value of every input, in order, into one JSON array
/// for `--slurp` to index, without materializing any of them (#2847).
///
/// Each value is copied as the bytes it already has -- number spellings,
/// string escapes and whitespace inside it are untouched -- so the lazy route
/// reads exactly what the document route would have decoded. Nothing is
/// validated beyond what [`split_json_values`] checks to find a value's end,
/// which is the same rule the default route applies (#2103): a malformed
/// *member* is reported only if the filter reads it, where the splitter's own
/// failures (and `--validate`) still stop the whole stream, as they always did
/// under `--slurp`.
///
/// `raw_inputs` is consumed so each file's buffer is freed once it has been
/// copied: a run over several files gives memory back as the join grows, while
/// a single file is held alongside its copy until the copy is complete, so the
/// transient peak is about twice that file (the index then replaces it). The
/// spans cost 16 bytes per top-level value on top. Failures surface in file
/// order, each file validated and split before the next is looked at, as
/// `get_inputs` has always done.
pub(super) fn slurp_documents(
    raw_inputs: Vec<Vec<u8>>,
    originals: &[Option<LossySource>],
    files: &[PathBuf],
    validate: bool,
    seams: &[Seam],
) -> core::result::Result<SlurpedInput, SlurpFailure> {
    let last = raw_inputs.len().saturating_sub(1);
    // #7576: the join is a second copy of the input; when there is no room for it, the answer is jq's
    // to an allocation that fails, as for the read before it.
    let mut combined = Vec::new();
    if combined
        .try_reserve_exact(raw_inputs.iter().map(Vec::len).sum::<usize>() + 2)
        .is_err()
    {
        abort_cannot_allocate(); // patchcov: coverage tolerate-line reason="a run that aborts writes no coverage profile (#7576)"
    }
    let mut eof_line = 0;
    combined.push(b'[');
    let mut wrote_value = false;
    // Where the current file starts in jq's input, which counts lines across files (#5555).
    let mut origin = StreamOrigin::ALONE.file;
    for (idx, raw) in raw_inputs.into_iter().enumerate() {
        if validate {
            let filename = files.get(idx).map(|p| input_display_name(p));
            validate_json_input(&raw, filename.as_deref()).map_err(SlurpFailure::Validation)?;
        }
        let (spans, split_error) = split_json_values(&raw);
        if let Some(offset) = split_error {
            let read = originals
                .get(idx)
                .and_then(Option::as_ref)
                .map_or(raw.as_slice(), |lossy| lossy.original.as_slice());
            // #5497: jq meets its depth limit first when the refused bracket comes first.
            if jq::jq_depth_fault_offset(&raw[offset..]).is_some() {
                // #6628: and names where its parser stood, as the stream route does. The first
                // fault of the stream is the one jq meets, an earlier one included.
                return Err(SlurpFailure::DepthLimit(slurp_fault(
                    files, idx, read, origin,
                )));
            }
            // #7807: a bare token straight before the stream's last byte, an opener (`1[`), is no
            // exception: jq 1.7.1 put it in the array before the error (#6004), and jq 1.8.2 meets
            // the fault before it closes the array ([`jq_stream_errors::slurp`]).
            return Err(SlurpFailure::Unsplittable(slurp_fault(
                files, idx, read, origin,
            )));
        }
        if idx != last {
            // The next file starts where jq's line and column counts leave off here.
            // (counted over the bytes as read, #5964)
            origin = advance_position(
                origin,
                originals
                    .get(idx)
                    .and_then(Option::as_ref)
                    .map_or(raw.as_slice(), |lossy| lossy.original.as_slice()),
            );
        }
        for (start, end) in spans {
            if wrote_value {
                combined.push(b',');
            }
            combined.extend_from_slice(&raw[start..end]);
            wrote_value = true;
        }
        if idx == last {
            // The last file's own lines, without a token moved onto it (#4316).
            let own = seams.get(idx).map_or(&raw[..], |seam| seam.own(&raw));
            eof_line = line_at(own, own.len());
        }
    }
    combined.push(b']');
    Ok(SlurpedInput {
        combined,
        last_source: last,
        eof_line,
    })
}

/// Parse a JSON value from a string (`--argjson`/`--jsonargs`), preserving
/// the original number-literal spelling the way document-sourced numbers
/// already do (#1058) -- unlike `serde_json::Value::Number`, which
/// round-trips only through Rust's own `f64`/`i64` `Display` and loses e.g.
/// trailing zeros (`1.500` -> `1.5`) or exponent notation (`1e100` -> the
/// fully-expanded digit string), the way a filter-literal number
/// (`Literal::NumberLiteral`, #1035) or a document-sourced one
/// (`OwnedValue::from_number_bytes`) does not.
///
/// #2052: the gate is [`validate::validate_jq_lenient`] -- this crate's own
/// RFC 8259 validator in jq's accept-set -- then
/// [`json_bytes_to_owned_value_checked`] over the same, now-known-valid
/// text. It used to be `serde_json::from_str::<serde_json::Value>` followed,
/// on failure, by a retry against a text-rewriting normalizer chain, one
/// normalizer per leniency jq allows and `serde_json` does not
/// (#1094/#2012/#2240). That shape cost a fourth normalizer per new
/// leniency and had already shipped one composition bug (#2012: two
/// normalizers applied independently against the untouched original
/// rejected `[007,"\udc00"]`, which needs both); stating the accept-set
/// once, in the validator, replaces the chain, the retry and the second
/// validation pass together.
///
/// **Dropping `serde_json` here is a fidelity gain, not a trade.** #1095
/// chose `serde_json::Value` over the cheaper `IgnoredAny` to reject a
/// magnitude-overflowing literal, on the reasoning that `1e400` would
/// otherwise materialize as `null`. Both halves have since stopped holding:
/// the materializer preserves the literal (`1E+400`, the same answer the
/// `--slurpfile` and primary-input paths already give), and jq 1.7.1 does
/// not reject it either -- `jq -nc --argjson x 1e400 '$x'` is `1E+400`, so
/// the rejection was a divergence only `--argjson`/`--jsonargs` still
/// carried.
pub(super) fn parse_json_value(s: &str) -> Result<OwnedValue> {
    #[cfg(test)]
    ARG_JSON_PARSES.with(|n| n.set(n.get() + 1));
    // #5291: jq's parser skips a leading BOM here too, but a BOM-only text is still not JSON.
    let s = match s.strip_prefix('\u{feff}') {
        Some(rest) if !trim_json_whitespace(rest).is_empty() => rest,
        _ => s,
    };
    let s = trim_json_whitespace(s);
    // Nothing to parse is not `null`: jq refuses `--argjson x ''` (exit 2), as it does `' '`.
    if s.is_empty() {
        anyhow::bail!("Invalid JSON: empty text");
    }

    // #7881: first the one-pass reader of plain RFC 8259 text, as a `--slurpfile` file is read
    // (#6110). It builds a value as the route below does and declines anything else (a leniency,
    // a repeated key, a lone surrogate escape, `nan`, nesting past its own ceiling, an error),
    // which that route then decides, so every refusal stays its own.
    if let Some(value) = jq::parse_plain(s) {
        return Ok(value);
    }
    parse_json_value_indexed(s)
}

/// [`parse_json_value`]'s route for a text the one-pass reader declines (#7881), and the one that
/// decides every refusal: the validator in jq's accept-set, then the index and the checked
/// materializer over the same text. `s` is the text without its BOM and surrounding white space.
pub(super) fn parse_json_value_indexed(s: &str) -> Result<OwnedValue> {
    // #6637: containers may nest as deep as jq's parse-depth ceiling, not the validator's default
    // of 128 (as `fromjson` reads them, #5688). jq counts an object as two entries of that
    // ceiling, so a text past the old default is also put to jq's own count.
    let mut validator = validate::Validator::new(s.as_bytes())
        .jq_lenient()
        .with_max_depth(jq::JQ_MAX_PARSING_DEPTH);
    validator
        .validate()
        .map_err(|e| anyhow::anyhow!("Invalid JSON: {s}: {e}"))?;
    if validator.deepest() > jq::JQ_MAX_PARSING_DEPTH / 2
        && jq::jq_depth_fault_offset(s.as_bytes()).is_some()
    {
        anyhow::bail!("Invalid JSON: {s}: Exceeds depth limit for parsing");
    }
    // #2295: the checked materializer, not the bare panicking one -- `s` is
    // genuinely external text, and the depth guard has to be this call's
    // own rather than an incidental by-product of whatever validated it.
    json_bytes_to_owned_value_checked(s.as_bytes())
        .map_err(|e| anyhow::anyhow!("Invalid JSON: {s}: {e}"))
}

#[cfg(test)]
std::thread_local! {
    /// How many texts [`parse_json_value`] has parsed on this thread, for the tests that pin one
    /// parse of each `--argjson` text and `--jsonargs` word (#7881).
    pub(super) static ARG_JSON_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The four bytes jq's lexer skips between tokens. Not `char::is_whitespace`, which also takes a
/// form feed, a vertical tab and the Unicode spaces that jq refuses (#5654).
pub(crate) fn is_json_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// `s` without the JSON whitespace at either end (#5654).
fn trim_json_whitespace(s: &str) -> &str {
    s.trim_matches(is_json_whitespace)
}

/// Parse a JSON stream (multiple JSON values) from a string. Backs both
/// `--slurpfile` and, more heavily, the crate's own default/primary JSON
/// document-input path (see the `evaluate_input_streaming` call site above, reached
/// on every ordinary `sjq`/`succinctly jq` invocation that isn't
/// `--seq`/`--raw-input`/`--input-dsv`).
///
/// Preserves number-literal source fidelity the same way `parse_json_value`
/// does for `--argjson` (#1058, extended here to `--slurpfile`, #1093):
/// `serde_json::Deserializer::byte_offset()` delimits each value's own
/// span within the stream, and [`json_bytes_to_owned_value_checked`]
/// materializes the real result from that span.
///
/// Doesn't *primarily* share span-finding with `find_json_values` (above,
/// #1163 follow-up question), despite both walking a byte string to
/// delimit consecutive JSON values: `find_json_values` is a permissive,
/// jq-compatible scanner (accepts a leading `.` as a number start, doesn't
/// reject trailing garbage) with no `serde_json` dependency at all, while
/// this function's own validation strictness is load-bearing for more than
/// just `--slurpfile`'s CLI-arg error message -- the main input path's
/// [`parse_json_stream_prefix`], which shares this function's accept-set
/// value by value, depends on rejecting everything the splitter would
/// reject, so `get_inputs`' span cross-check never diverges.
///
/// It *does* fall back to `find_json_values` on a `serde_json` failure,
/// though (#1243): real jq's own number parser tolerates a leading zero
/// (`007`) that strict JSON doesn't (#1094), and unlike `parse_json_value`,
/// which since #2052 states that leniency directly in
/// `validate::validate_jq_lenient`'s accept-set, this function also backs
/// plain `--slurp` on the crate's own *primary* document-input path, where
/// stripping leading zeros from a re-validated copy but still needing to
/// materialize spans from the *original* text hits the same
/// offset-doesn't-shrink-in-lockstep problem `find_json_values` was built
/// to solve for a single document already. `find_json_values` already
/// tolerates a leading zero on its own (`number_literal_end` has no
/// leading-zero rejection), so retrying through it instead, only on
/// failure, fixes the divergence without weakening the happy path's
/// validation: this function's accepted-input set only ever *grows* to
/// match `find_json_values`'s own (never shrinks below `serde_json`'s), so
/// the main input path's cross-check invariant above still holds -- it
/// still never diverges, just via equality now instead of strict subset.
/// A `--slurpfile` file or a data import's file (`import "d" as $d;`) read as jq reads it: its
/// bytes parsed as one stream of JSON values ([`parse_json_stream`]), the bytes of a string that
/// are not UTF-8 decoded as the main input's are (#7436, #7604).
///
/// A file it refuses is refused in the words of jq's parser for the first fault it meets, with
/// jq's line and column (#7769): `Unfinished JSON term at EOF at line 2, column 0`, where
/// `serde_json` and the splitter word the same faults their own way. jq's parser reads the bytes
/// as they are, so the model reads them too, past the byte-order mark jq skips: a byte that is not
/// UTF-8 is one column to it, where the decoded text holds three for its U+FFFD. Where the model
/// reads every value (a fault of succinctly's own, such as a nesting depth the materializer
/// refuses past jq's), the refusal keeps its own words.
///
/// A NUL outside a string is the model's `Invalid character` at the NUL (#7966), as on the main
/// input.
pub(super) fn parse_json_file(bytes: &[u8]) -> Result<Vec<OwnedValue>> {
    let parsed = match core::str::from_utf8(bytes) {
        Ok(text) => parse_json_stream(text),
        Err(_) => parse_json_stream(
            &succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(bytes),
        ),
    };
    let error = match parsed {
        Ok(values) => return Ok(values),
        Err(error) => error,
    };
    let read = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Some(message) = jq::jq_stream_fault([read], 1, 0) {
        return Err(anyhow::anyhow!(message));
    }
    Err(error)
}

pub(super) fn parse_json_stream(s: &str) -> Result<Vec<OwnedValue>> {
    // #5291: jq's parser skips a leading BOM before anything else, so whitespace ahead of one
    // leaves it standing, to be refused.
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    // Each `--slurpfile` file is an input of its own to jq, its lines counted from 1 (#5497).
    let (text, lead) = (
        s.as_bytes(),
        s.len() - s.trim_start_matches(is_json_whitespace).len(),
    );
    let s = trim_json_whitespace(s);
    if s.is_empty() {
        return Ok(vec![]);
    }

    let origin = Some(StreamOrigin::ALONE);
    match parse_json_stream_strict(s, origin, text, lead) {
        Ok(values) => Ok(values),
        Err(e) => {
            let bytes = s.as_bytes();
            // #7758: a text the strict pass refuses for an escape jq's parser refuses, or one whose
            // fallback below would accept it (a key that does not decode becomes its source
            // span), is refused in the words of jq's parser for the first fault it meets.
            if jq::jq_refused_escape_offset(bytes).is_some() {
                if let Some(message) = jq::jq_stream_fault([text], 1, 0) {
                    return Err(anyhow::anyhow!(message));
                }
            }
            match find_json_values(bytes) {
                Ok(spans) => spans
                    .into_iter()
                    .map(|(start, end)| {
                        stream_document_checked(&bytes[start..end], origin, text, lead + start)
                    })
                    // Wrapped rather than flattened, for the same reason as
                    // the sibling site in `parse_json_stream_strict`: the
                    // caller reports a document error in jq's channel at
                    // exit 5, and can only recognise it by type (#1194).
                    .collect::<core::result::Result<Vec<_>, _>>()
                    .map_err(|de| anyhow::Error::from(MalformedJsonError::new(de))),
                Err(_) => Err(e),
            }
        }
    }
}

/// [`parse_json_stream`] for a document input stream: every value before the
/// first malformed one, and that one's error, rather than all or nothing
/// (#2961).
///
/// Accepts exactly what [`parse_json_stream`] accepts value by value: the
/// strict pass first, and on its failure the same splitter-plus-checked-
/// materializer fallback. The only difference is what a failure keeps.
/// A splitter failure reads `Invalid JSON text`, the wording the lazy path
/// already reports for the same failure.
///
/// `origin` places `s` in jq's input for the depth limit's message, or is `None` for a stream
/// jq reads with no depth limit (`--stream`, #5497). `form` is what each document becomes.
pub(super) fn parse_json_stream_prefix(
    s: &str,
    origin: Option<StreamOrigin<'_>>,
) -> (Vec<OwnedValue>, Option<EvalError>) {
    // The same trim as [`parse_json_stream`]'s (#5654), so the two accept the same text.
    let (text, lead) = (
        s.as_bytes(),
        s.len() - s.trim_start_matches(is_json_whitespace).len(),
    );
    let s = trim_json_whitespace(s);
    if s.is_empty() {
        return (vec![], None);
    }
    if let Ok(values) = parse_json_stream_strict(s, origin, text, lead) {
        return (values, None);
    }
    // #7758: the first escape jq's parser refuses. The strict pass refuses a text with one, and the
    // walk below stops at the document that holds it: a key that does not decode becomes its source
    // span, so that document would convert.
    let escape_fault = jq::jq_refused_escape_offset(s.as_bytes());
    // #5555: jq's parser names the first fault of the text, which can sit inside a value the
    // splitter delimits and the delimiter walk rejects, ahead of the one the splitter stopped at.
    // It reads the text as written: the newline after a bare token is part of its fault.
    let jq_fault = || {
        origin.and_then(|origin| {
            let (line, column) = origin.position(text, 0);
            jq::jq_stream_fault([origin.read.unwrap_or(text)], line, column)
        })
    };
    let bytes = s.as_bytes();
    let (spans, split_error) = split_json_values(bytes);
    let mut values = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        // #7758: jq stops at the document that holds the escape, whether or not it converts.
        if escape_fault.is_some_and(|at| end > at) {
            return match jq_fault() {
                Some(message) => (values, Some(EvalError::new(message))),
                None => (values, Some(EvalError::new("Invalid JSON text"))),
            };
        }
        match stream_document_checked(&bytes[start..end], origin, text, lead + start) {
            Ok(value) => values.push(value),
            Err(error) if error.is_decode_failure() => {
                return match jq_fault() {
                    Some(message) => (values, Some(EvalError::new(message))),
                    None => (values, Some(error)),
                };
            }
            // #6454: a fault the walk names in jq's own words (the depth limit) leaves jq's
            // parser where jq's model of it stops, which is not past the bytes jq drops.
            // #6465: the walk counts a depth refusal's column over the substituted text, jq over
            // the bytes it read, so where the two disagree on a depth refusal the model's is jq's.
            Err(error) => {
                let walked = error.to_string();
                return match jq_fault().filter(|message| {
                    *message == walked
                        || (jq::is_jq_depth_fault(message) && jq::is_jq_depth_fault(&walked))
                }) {
                    Some(message) => (values, Some(EvalError::new(message))),
                    None => (values, Some(error)),
                };
            }
        }
    }
    // #5497: jq meets its depth limit first when the refused bracket comes before the fault
    // the splitter stopped at.
    match split_error.map(|_| jq_fault()) {
        None => (values, None),
        Some(Some(message)) => (values, Some(EvalError::new(message))),
        Some(None) => (values, Some(EvalError::new("Invalid JSON text"))),
    }
}

/// The `serde_json`-validated core of [`parse_json_stream`], split out so
/// its own doc comment can describe the fallback wrapping it without also
/// re-explaining this half's mechanics inline.
///
/// `s` starts `lead` bytes into `text`, which `origin` places in jq's input (#5497). `form` is
/// what each document becomes.
pub(super) fn parse_json_stream_strict(
    s: &str,
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    lead: usize,
) -> Result<Vec<OwnedValue>> {
    // #6110: first the one-pass reader of plain RFC 8259 text, which is what a stream almost
    // always holds. It builds each value as the route below does and declines anything else
    // (a leniency, a repeated key, a lone surrogate, nesting past 64, an error), in which case
    // its values are dropped and that route runs over the whole text, so every message and
    // position stays its own.
    if let Some(values) = jq::parse_plain_stream(s) {
        return Ok(values);
    }
    // #7758: serde's `IgnoredAny` reads a `\u` escape without looking at the code it names, and a
    // key that does not decode becomes its source span, so a text with an escape jq's parser
    // refuses (a high surrogate with no low one after it) would pass. The one-pass reader declines
    // every such text, so only one it declined is searched, and the callers' fallbacks word it.
    if jq::jq_refused_escape_offset(s.as_bytes()).is_some() {
        anyhow::bail!("Invalid JSON text: an escape jq refuses");
    }
    parse_json_stream_serde(s, origin, text, lead)
}

/// [`parse_json_stream_strict`]'s route for everything the one-pass reader declines (#6110): the
/// `serde_json` validation and the materializer, which also decides every error.
pub(super) fn parse_json_stream_serde(
    s: &str,
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    lead: usize,
) -> Result<Vec<OwnedValue>> {
    // Validate the whole stream via `serde_json::Deserializer` (for its own error message and its
    // rejection of anything that isn't valid, whitespace-or-self-delineated-separated JSON) --
    // but build nothing from it: the value is discarded, and the real result is materialized from
    // the same byte span instead, via this crate's own fidelity-preserving semi-indexer (#1058's
    // fix for `--argjson`, extended here to `--slurpfile`, #1093). `byte_offset()` gives each
    // value's own end position after a successful `.next()`; its start is the first
    // non-whitespace byte after the previous value's end -- JSON ASCII whitespace specifically
    // (`is_ascii_whitespace`, matching `find_json_values`'s own convention below, not Rust's
    // broader Unicode `char::is_whitespace`), since that's the same set `serde_json`'s own
    // separator-skipping recognizes between stream values.
    //
    // #5608: the validation target is `IgnoredAny`, not `Value`. That is the same trade
    // `parse_json_value` records for #1095 (`Value` was chosen there to reject a
    // magnitude-overflowing literal, a rejection the materializer made unnecessary and jq never
    // made), and it changes two things on this route, neither of them visible in the output
    // (`strict_stream_route_agrees_with_the_checked_route_5608` pins both):
    //
    // - what the pass accepts: a number outside `f64` (`1e999`) and a lone trailing surrogate
    //   escape, which `Value` refused and sent to the fallback below, are taken here, and
    //   materialize to the same values the fallback built;
    // - how deep it goes: `IgnoredAny` skips a value iteratively and has no recursion limit, so
    //   the nesting ceiling is the materializer's own, not `serde_json`'s 128 levels.
    //
    // The delimiters of a span it accepts are in place by construction, so the materializer does
    // not walk them again ([`Delimiters::SerdeValidated`]); the fallback's spans, which it has
    // not seen, do.
    let mut values = Vec::new();
    let mut deserializer =
        serde_json::Deserializer::from_str(s).into_iter::<serde::de::IgnoredAny>();
    let mut prev_end = 0;
    let bytes = s.as_bytes();

    while let Some(result) = deserializer.next() {
        result.context("Invalid JSON in stream")?;
        let end = deserializer.byte_offset();
        let start = bytes[prev_end..end]
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .map_or(prev_end, |offset| prev_end + offset);
        values.push(
            // Wrapped, not flattened to an `anyhow!` string: this is a data
            // error about the document, so the caller has to be able to tell
            // it apart from an I/O failure and report it in jq's own channel
            // at exit 5. Flattening lost that, and the run exited 1 with an
            // `Error:` prefix jq never prints (#1194).
            //
            // #2295: the checked materializer, whose own nesting check is
            // this call's guard rather than an incidental by-product of
            // whatever validated the text -- and since #5608 it is the only
            // one: `IgnoredAny` has no recursion limit to lean on.
            stream_document_validated(&bytes[start..end], origin, text, lead + start)
                .map_err(|e| anyhow::Error::from(MalformedJsonError::new(e)))?,
        );
        prev_end = end;
    }

    Ok(values)
}

/// Build the values (and, when `!slurp`, one `(source, line)` location per
/// value) for `--seq` input across the whole file list at once (#1571).
///
/// Concatenates every file's raw bytes, in order, and materializes the
/// value ranges the reader's single raw-byte walk found over that same
/// concatenation (`jq_seq_reader::SeqStreamWalk::values`, #3247) -- matching real
/// jq's own `-s` reader, which treats the entire multi-file input as one
/// continuous RFC 7464 byte stream and doesn't stop scanning a record at a
/// file boundary. The reader's own EOF-location rule
/// (`jq_seq_reader::SeqStreamWalk::slurp_position_lost`) walks the same
/// full stream for the same reason: it can only ever see genuine
/// end-of-input, never a false EOF at some earlier file's own end -- no
/// separate per-file special-casing needed for that interaction.
///
/// `!slurp` locations come from the same walk, one per value
/// (`jq_seq_reader::SeqStreamWalk::locations`, #3250): the file and line
/// jq's reader stood at when it *yielded* the value, not the file holding
/// its end offset. A value dropped by the materializer drops its location
/// with it, since both are looked up by the value's index.
pub(super) fn build_seq_values(
    // The raw sources, before any UTF-8 substitution (#3247).
    raw_sources: &[(Option<usize>, Vec<u8>)],
    // `jq_seq_reader::SeqStreamWalk::values` for these same sources: raw
    // offsets into their concatenation.
    ranges: &[(usize, usize)],
    // `jq_seq_reader::SeqStreamWalk::locations`, parallel to `ranges`: each
    // value's `(source index, line)` as jq reports it (#3250).
    value_locations: &[(usize, usize)],
    locations: &mut InputLocations,
    slurp: bool,
) -> Vec<OwnedValue> {
    // One source (stdin, or a single file) is borrowed as is; only a
    // multi-file stream, whose records can span a boundary, is copied into
    // one buffer.
    let combined: std::borrow::Cow<'_, [u8]> = match raw_sources {
        [(_, only)] => std::borrow::Cow::Borrowed(only),
        _ => {
            let mut all = Vec::with_capacity(raw_sources.iter().map(|(_, raw)| raw.len()).sum());
            for (_, raw) in raw_sources {
                all.extend_from_slice(raw);
            }
            std::borrow::Cow::Owned(all)
        }
    };
    let parsed = seq_values_with_indices(&combined, ranges);

    if !slurp {
        debug_assert_eq!(
            value_locations.len(),
            ranges.len(),
            "one location per value"
        );
        for &(_, index) in &parsed {
            let (source, line) = value_locations[index];
            locations.push(raw_sources[source].0.unwrap_or(0), line);
        }
    }

    parsed.into_iter().map(|(v, _)| v).collect()
}

/// Build the values and one `(source, line)` location per value for
/// raw-input (`-R`) mode across the whole file list at once (#1809).
///
/// Concatenates the files like [`build_seq_values`] and maps each line's
/// end offset back to a file and line with [`remap_ends_to_locations`]
/// (`--seq` no longer does: its locations come from where jq's reader
/// yielded each value, #3250): real jq's `-R` reader treats multiple files as one
/// continuous byte stream for line-splitting too -- confirmed live against
/// jq 1.7.1 that a file's own unterminated trailing line joins with the
/// next file's first line, the same way `--seq` joins a boundary-split
/// record. This can't reuse the `--seq` reader itself
/// (RS-delimited/JSON-shaped, not newline-shaped), so it does its own `\n`
/// scan to find each line's byte range instead.
///
/// Splits on `\n` matching [`str::lines`]'s own rule that a trailing `\n`
/// does not open an extra empty final line, but -- unlike `str::lines()`
/// -- keeps a trailing `\r` as part of each line's content rather than
/// stripping it: real jq's `-R` reader never strips `\r` either (confirmed
/// live: `printf 'abc\r\n' | jq -R -c '.'` => `"abc\r"`, not `"abc"`). This
/// needs its own scan rather than calling `str::lines()` regardless, since
/// that discards the byte offsets this needs for the remap.
///
/// Attributing each line's *end* offset to a file via
/// `remap_ends_to_locations` also fixes a real jq 1.7.1 line-number quirk
/// single-file `-R` already had wrong: a final line with no trailing `\n`
/// reports the *previous* completed line's number, not one past it
/// (confirmed live: `printf 'abc\ndef' | jq -R -c '., input_line_number'`
/// reports `1` for both lines, not `1` then `2`) -- no test previously
/// covered this, since every existing `-R` fixture's lines were all
/// `\n`-terminated.
///
/// Never called under `--slurp`: `-R -s` without `--input-dsv` returns
/// early above this point, and `-R -s --input-dsv` takes the per-file DSV
/// branch instead (DSV is checked first in that loop's `if`/`else`), so
/// `args.raw_input && args.input_dsv.is_none()` -- this function's own
/// call-site guard -- can only be reached with `slurp == false`.
pub(super) fn build_raw_input_values(
    raw_inputs: &[(Option<usize>, String)],
    locations: &mut InputLocations,
) -> Vec<OwnedValue> {
    let (combined, file_ends) = concat_with_file_ends(raw_inputs);

    // ((content start, content end), line's own attribution-end offset --
    // the `\n`'s own position, or `combined.len()` for a final unterminated
    // line).
    let mut lines: Vec<((usize, usize), usize)> = Vec::new();
    let bytes = combined.as_bytes();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            lines.push(((start, idx), idx));
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        lines.push(((start, bytes.len()), bytes.len()));
    }

    remap_ends_to_locations(
        lines.iter().map(|&(_, end)| end),
        raw_inputs,
        &file_ends,
        locations,
    );

    lines
        .into_iter()
        .map(|((content_start, content_end), _)| {
            OwnedValue::String(combined[content_start..content_end].to_string().into())
        })
        .collect()
}

/// Concatenate every file's decoded content, in order, into one string,
/// with `jq_seq_reader::source_ends` for it -- [`build_raw_input_values`]'s
/// view of the whole multi-file input as one continuous stream of lines.
fn concat_with_file_ends(raw_inputs: &[(Option<usize>, String)]) -> (String, Vec<usize>) {
    let combined: String = raw_inputs.iter().map(|(_, raw)| raw.as_str()).collect();
    (combined, crate::cli::jq_seq_reader::source_ends(raw_inputs))
}

/// Map each `end` offset in `ends` (non-decreasing, an exclusive position
/// within the `combined` stream `file_ends` was built from -- see
/// [`concat_with_file_ends`]) to its owning file and file-local line
/// number, pushing one `(source, line)` location per `end` onto
/// `locations` in the same order. [`build_raw_input_values`]'s (`-R`) only:
/// `--seq` names a value from where jq's reader yielded it instead
/// (`jq_seq_reader::value_locations`, #3250), which this end-offset rule
/// gets wrong for a value ending at a file's end.
///
/// A value/line ending *exactly* at a file boundary is attributed to the
/// file *starting* there, not the file ending there: `partition_point`'s
/// `fe <= end` predicate (not `fe < end`) is what makes that call, since
/// `file_ends[i]` is both file `i`'s own exclusive end and file `i+1`'s
/// start offset -- an `end` equal to that offset means the byte the
/// line's own trailing delimiter occupies is the *first* byte of
/// file `i+1`, not the last byte of file `i`. Getting this wrong (an
/// earlier version of both callers used `fe < end`) misattributes the
/// line/record to the wrong file entirely whenever a file's sole content is
/// the delimiter that terminates the *previous* file's unterminated
/// trailing content -- confirmed live against jq 1.7.1 in exactly that
/// degenerate case (three files `"abc"`, `"\n"`, `"def\n"`): both the
/// reported line number and the `error(...)` location moved to the correct
/// (second) file once fixed, matching jq exactly; before the fix both
/// pointed at the first file instead.
///
/// `current` caches the one [`LineCounter`] in use, replaced only when
/// `partition_point` reports a new file index -- since `end` values are
/// non-decreasing, that index is too, so this never backtracks to a file
/// already passed.
pub(super) fn remap_ends_to_locations<S: AsRef<[u8]>>(
    ends: impl Iterator<Item = usize>,
    raw_inputs: &[(Option<usize>, S)],
    file_ends: &[usize],
    locations: &mut InputLocations,
) {
    let mut current: Option<(usize, LineCounter<'_>)> = None;
    for end in ends {
        let file_idx = file_ends
            .partition_point(|&fe| fe <= end)
            .min(file_ends.len().saturating_sub(1));
        if current.as_ref().map(|(idx, _)| *idx) != Some(file_idx) {
            current = Some((file_idx, LineCounter::new(raw_inputs[file_idx].1.as_ref())));
        }
        let file_start = if file_idx == 0 {
            0
        } else {
            file_ends[file_idx - 1]
        };
        let src = raw_inputs[file_idx].0.unwrap_or(0);
        let line = current
            .as_mut()
            .expect("just set above")
            .1
            .advance_to(end.saturating_sub(file_start));
        locations.push(src, line);
    }
}

/// Materialize the `--seq` values [`jq_seq_reader::walk_stream`] found:
/// each `(start, end)` range is raw offsets into `combined`, the
/// concatenated raw sources, and comes back paired with its index in
/// `ranges`, which is also its index in the walk's locations.
///
/// The reader already checked every value's grammar, so this only
/// decodes; `json_bytes_to_owned_value_checked` stays as defense in depth
/// (#2295). It keeps number-literal source fidelity (#1058/#1093), jq's
/// leading-zero tolerance (`007e5`, #1243), and an `f64`-overflowing
/// literal (`1e400` -> `1E+400`, #1267), all pinned by this module's
/// tests.
///
/// UTF-8 substitution happens here, per value, and only when the stream
/// has invalid UTF-8 at all (#3247). A value the reader accepted has
/// invalid bytes only inside its strings, and the substitution is scoped
/// per string (#1743), so this is what substituting the whole document
/// would have given -- without rewriting the bytes between values that the
/// reader decides on.
///
/// [`jq_seq_reader::walk_stream`]: crate::cli::jq_seq_reader::walk_stream
fn seq_values_with_indices(combined: &[u8], ranges: &[(usize, usize)]) -> Vec<(OwnedValue, usize)> {
    let first_invalid = first_invalid_utf8(combined);
    ranges
        .iter()
        .enumerate()
        .filter_map(|(index, &(start, end))| {
            seq_record_value(combined, first_invalid, start, end).map(|value| (value, index))
        })
        .collect()
}

/// Where the first invalid UTF-8 byte of a `--seq` stream is, `usize::MAX` for a valid one.
/// One pass over the whole stream: almost every stream is valid, and then no record needs a
/// check of its own; otherwise only a record reaching past it can hold one.
pub(super) fn first_invalid_utf8(combined: &[u8]) -> usize {
    succinctly::text::utf8::validate_utf8(combined)
        .err()
        .map_or(usize::MAX, |e| e.offset)
}

/// The value of the record at `start..end` of the `--seq` stream `combined`, for
/// [`seq_values_with_indices`] and [`LazySeqInputs`] (#6500), which must agree on every record.
/// `first_invalid` is [`first_invalid_utf8`] of the stream. `None` for a record the checked
/// materializer refuses, which both routes drop.
pub(super) fn seq_record_value(
    combined: &[u8],
    first_invalid: usize,
    start: usize,
    end: usize,
) -> Option<OwnedValue> {
    let raw = &combined[start..end];
    let substituted;
    let bytes = if end <= first_invalid || succinctly::text::utf8::validate_utf8(raw).is_ok() {
        raw
    } else {
        substituted = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(raw);
        substituted.as_bytes()
    };
    seq_record_plain_value(bytes).or_else(|| seq_record_general_value(bytes))
}

/// A record of plain RFC 8259 text read in one pass (#6620), where [`seq_record_general_value`]
/// indexes the record, walks it twice (its delimiters, then its conversion) and builds it from the
/// cursor: 52% of a 100 MB `--seq` stream with one truncated record (Apple M5), whose records all
/// take this route. `None` for anything the one-pass reader does not take (the leniencies jq has,
/// a repeated key, a depth past 128 levels, any grammar error), which the general route decides
/// exactly as it did.
pub(super) fn seq_record_plain_value(bytes: &[u8]) -> Option<OwnedValue> {
    succinctly::jq::parse_plain(std::str::from_utf8(bytes).ok()?)
}

/// The record read by the checked materializer: the route every record took before #6620, and
/// still the one that decides each record the one-pass reader declines (jq's leniencies such as
/// `nan` and leading zeros, a repeated key, nesting past 128 levels, a grammar error). Not
/// redundant: without it those records would be dropped.
pub(super) fn seq_record_general_value(bytes: &[u8]) -> Option<OwnedValue> {
    // #2295: it also holds the record to the nesting ceiling and the grammar, which the walk has
    // already checked and which this keeps as defense in depth.
    json_bytes_to_owned_value_checked(bytes).ok()
}

/// Real jq's own stderr warning ("`jq: ignoring parse error: ...`") for a
/// `--seq` (RFC 7464) input with no RS byte anywhere at all -- one of
/// jq's several message templates for a dropped malformed record; see
/// `get_inputs`'s own call site for which combinations must never reach
/// this at all (`-R`, DSV, `-n` + a forced real read). `None` if `raw_bytes`
/// contains an RS byte anywhere (a different, unimplemented set of
/// templates applies then -- #1723) or is fully empty of any source.
///
/// A single pass over every source's bytes, bailing out the moment an RS
/// byte is seen, rather than one pass to check for an RS byte and a
/// second to count line/column -- the two were separate passes over the
/// identical bytes in an earlier version of this function, found by
/// review. Operates on raw bytes, not `--seq`'s later UTF-8-decoded
/// `String`s: an invalid byte becomes a 3-byte U+FFFD once
/// `substitute_invalid_utf8_jq_style` (#1617) runs, which would overcount
/// the column real jq counts against the *original* stream.
///
/// A leading UTF-8 BOM is stripped before counting, matching real jq
/// (oracle-verified: `printf '\xef\xbb\xbf1 2' | jq --seq '.'` reports
/// column 3, not 6) -- tracked via `bytes_seen_before_this_source == 0`,
/// not "is this the first element of `raw_bytes`": an earlier version
/// used the latter and silently failed to strip a BOM that lived in the
/// first *non-empty* source when preceded by an empty one (found by
/// review, oracle-verified: `jq --seq -c '.' empty.txt bom.txt` strips
/// the BOM in the second file, since real jq treats every source as one
/// continuous stream).
///
/// Every byte is counted and searched for an RS, a NUL and what follows it in an
/// `fgets` chunk with no newline included: jq 1.7.1 measured such a chunk by
/// `strlen`, so `ab\0cd` reported column 2, which the reader does not reproduce
/// (#7966), and reports column 5 as jq 1.8.2 does. jq's BOM detection consumes a
/// *partial*, never-completed `EF`/`EF BB` prefix too, not just a full 3-byte
/// match (`jq_seq_reader::bom_prefix`).
pub(super) fn seq_no_rs_byte_warning(raw_bytes: &[(Option<usize>, Vec<u8>)]) -> Option<String> {
    let (line, column) = seq_no_rs_byte_position(raw_bytes)?;
    Some(crate::cli::jq_seq_reader::ignored_parse_error(&format!(
        "Unfinished abandoned text at EOF at line {line}, column {column}"
    )))
}

/// The `(line, column)` of the end of a `--seq` stream with no RS byte anywhere, which is where
/// jq's `Unfinished abandoned text at EOF` is reported (#1525); `None` when an RS byte exists or
/// there is no source at all. [`seq_no_rs_byte_warning`] words it as the warning a non-`-n` run
/// prints; `-n` with `input`/`inputs` raises it as an error instead (#5636).
pub(super) fn seq_no_rs_byte_position(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
) -> Option<(usize, usize)> {
    if raw_bytes.is_empty() {
        return None;
    }
    // A *malformed* BOM is the one case where "no RS byte anywhere" does not imply #1525's
    // template: it costs jq a `parser_reset` that leaves the parser reading rather than waiting
    // for an RS, so the reader owns that case (#1723); the scan says so as it says it met an RS.
    // Each source is fed whole: jq starts a read at each file's start. #7260: one definition with
    // the windowed route's scan.
    let mut scan = crate::cli::jq_seq_reader::NoRsScan::default();
    for (_, raw) in raw_bytes {
        scan.feed(raw, true)?;
    }
    Some(scan.position())
}
