//! The bounded scan that says whether a document can be read lazily.

use super::*;

thread_local! {
    /// Set by [`get_inputs`] for the call site that seeds the `input` queue, which takes it.
    pub(super) static LAZY_STREAM_INPUTS: std::cell::RefCell<Option<LazyStreamInputs>> =
        const { std::cell::RefCell::new(None) };
    /// Set by [`get_inputs`] for the call site that seeds the `input` queue, which takes it.
    pub(super) static LAZY_JSON_INPUTS: std::cell::RefCell<Option<std::collections::VecDeque<LazyJsonInputs>>> =
        const { std::cell::RefCell::new(None) };
    /// Set by [`get_inputs`] for `-R` (#5857): each file's source tag and text, in order, which the
    /// call site that seeds the `input` queue takes.
    pub(super) static LAZY_RAW_INPUTS: std::cell::RefCell<Option<Vec<(u32, String)>>> =
        const { std::cell::RefCell::new(None) };
    /// Set by [`get_inputs`] with [`LAZY_RAW_INPUTS`] for sources read a window at a time (#7023,
    /// #7024): for each file of it, in order, the windows after the text it holds, which the producer
    /// of the lines reads as it goes.
    pub(super) static LAZY_RAW_WINDOWS: std::cell::RefCell<Option<Vec<Option<window::LineWindows>>>> =
        const { std::cell::RefCell::new(None) };
    /// Set by [`get_inputs`] for a `--seq` stream (#6500): its records, converted as the program
    /// reads them, which the call site that seeds the `input` queue takes.
    pub(super) static LAZY_SEQ_INPUTS: std::cell::RefCell<Option<LazySeqInputs>> =
        const { std::cell::RefCell::new(None) };
    /// Set by [`get_inputs`] for a `--seq` stream walked as it is read (#7775), which the call site
    /// that seeds the `input` queue takes.
    pub(super) static LAZY_SEQ_WALKS: std::cell::RefCell<Option<WalkedSeqInputs>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Test-only: makes [`get_inputs`] take the eager route for every stream, the reference the
    /// lazy route is compared with (#5958).
    pub(super) static LAZY_ROUTE_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a test has turned the lazy route off ([`LAZY_ROUTE_OFF`]); never outside tests.
pub(super) fn lazy_route_forced_off() -> bool {
    #[cfg(test)]
    {
        LAZY_ROUTE_OFF.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// A document at most this long cannot nest deeper than [`LAZY_JSON_MAX_DEPTH`].
const LAZY_JSON_SHALLOW_LEN: usize = 64;

/// A stream that turns malformed is read lazily up to its fault only when that start covers at least
/// this fraction of its bytes (#5853): below it the text is kept alive for next to nothing.
pub(super) const LAZY_START_MIN_FRACTION: usize = 4;

/// The nesting a lazily converted document may have. Far under every limit that can make a
/// conversion fail (jq's input depth limit, the owned tree's), so a document that passes cannot
/// fail when it is read -- an error there would surface mid-stream, where the eager route reports
/// it with the stream's position (#5497).
pub(super) const LAZY_JSON_MAX_DEPTH: usize = 64;

/// Whether `bytes` (one JSON value) nests no deeper than `limit`, string- and escape-aware.
pub(super) fn json_depth_at_most(bytes: &[u8], limit: usize) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > limit {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// The inputs a run reads: the files that opened, their bytes, and the ones that did not.
pub(super) type PreparedInputs = (Vec<PathBuf>, Vec<Vec<u8>>, OpenFailures);

/// One file's documents scanned up front, and where its scan goes on, with the chunks scanned so
/// far, when more text follows them (#5857, #6455).
pub(super) type LazySourceScan = (Vec<(usize, usize)>, Option<(usize, usize)>);

/// The lazy route's sources for a stream of several files (#5857), and the end of the stream. When
/// the first file with a document does not start with a clean chunk (a parse error, a BOM, a
/// document nested too deeply, or a token the next file goes on with), or ends in a number or
/// literal before the last file, the files are stitched and asked about again (`seams` is then the
/// stitch's), and a stitched stream that is still turned down, or one with no document in any
/// file, is the eager route's.
///
/// Only the first file with a document is scanned here, and only its first chunk: every file is
/// scanned a chunk at a time as the program reads it (#5856, #6450), and a later one is not touched
/// until the producer gets to it (#6455). A fault in a file, or a number or literal ending one
/// before the last, then hands the rest of the stream to the eager reader
/// ([`hand_off_later_sources`]).
///
/// A file of white space holds no document and takes no part in the stream's reads. When the last
/// one is, the stream ends on its newlines and in no read that completes a value: a bare number
/// or literal that ended an earlier file is the eager reader's, whose stitch moves it onto that
/// file (#4305).
pub(super) fn lazy_json_sources(
    raw_inputs: &[(Option<usize>, String)],
    seams: Option<&[Seam]>,
) -> SeveralStart {
    let blank = |raw: &str| {
        raw.bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    };
    let Some(first) = raw_inputs.iter().position(|(_, raw)| !blank(raw)) else {
        return SeveralStart::Eager;
    };
    // Unstitched, a first file that runs into the next is read again after the stitch.
    let turned_down = if seams.is_some() {
        SeveralStart::Eager
    } else {
        SeveralStart::Stitch
    };
    let last_pos = raw_inputs.len() - 1;
    let mut sources = Vec::with_capacity(raw_inputs.len());
    for (pos, (_, raw)) in raw_inputs.iter().enumerate() {
        let scan = if pos < first || (pos > first && blank(raw)) {
            (Vec::new(), None)
        } else if pos > first {
            (Vec::new(), Some((0, 0)))
        } else {
            let chunk = lazy_json_scan_chunk(raw, 0, lazy_chunk_budget(0));
            let mut spans = chunk.spans;
            match chunk.end {
                ChunkEnd::Fault => return turned_down,
                ChunkEnd::More => {
                    let at = spans.last().map_or(0, |&(_, end)| end);
                    (spans, Some((at, 1)))
                }
                ChunkEnd::Done => {
                    let bare_end = spans.last().is_some_and(|&(start, end)| {
                        end == raw.len() && !matches!(raw.as_bytes()[start], b'{' | b'[' | b'"')
                    });
                    if bare_end && pos < last_pos {
                        return turned_down;
                    }
                    spans.shrink_to_fit();
                    (spans, None)
                }
            }
        };
        sources.push(scan);
    }
    let (Some((last_spans, last_more)), Some((_, last))) = (sources.last(), raw_inputs.last())
    else {
        return SeveralStart::Eager; // patchcov: coverage tolerate-line reason="unreachable: a file holds a document, so there is a last one"
    };
    let last = last.as_bytes();
    // The bytes the stitch moved onto the last file are not its lines (#4316).
    let base = seams
        .and_then(<[Seam]>::last)
        .map_or(0, |seam| seam.base.min(last.len()));
    let tail = if last_spans.is_empty() && last_more.is_none() {
        EofTail {
            newlines: count_newlines(&last[base..]) as u64,
            unknown: false,
        }
    } else if sources.iter().any(|(_, more)| more.is_some()) {
        // Settled when the producer's scan reaches the end.
        EofTail {
            newlines: 0,
            unknown: true,
        }
    } else {
        EofTail::of_clean_source(last, last_spans, base)
    };
    SeveralStart::Lazy(tail, sources)
}

/// What [`lazy_json_sources`] made of a stream of several files.
pub(super) enum SeveralStart {
    /// The end of the stream and each file's documents: the route takes it.
    Lazy(EofTail, Vec<LazySourceScan>),
    /// The first file with a document runs into the next: stitch the files and ask again.
    Stitch,
    /// The eager loop reads it.
    Eager,
}

/// The byte range of every document of `raw`, when a program reading `input`/`inputs` can convert them as
/// they are read (#5661): the whole stream is plain, strict JSON that `serde_json` accepts, the
/// splitter and `serde_json` agree on where each document ends, and no document nests deeply
/// enough for its conversion to fail. `None` for anything else -- a parse error, a BOM, a number
/// jq reads and `serde_json` refuses -- and the eager route then reads the stream, with its error
/// placement, as it always did.
/// What the lazy input route reads of a stream (#5853): the documents before the first fault, and
/// whether there was one.
#[cfg(test)]
pub(super) struct LazyScan {
    /// The byte range of each document `serde_json` and the splitter agree on, shallow enough to
    /// convert, before the first thing that is not one.
    pub(super) spans: Vec<(usize, usize)>,
    /// Whether `spans` is the whole stream: no fault, no BOM, nothing left over.
    pub(super) clean: bool,
}

/// The documents of a stream the lazy input route converts as they are read, and whether that is the
/// whole stream. For one that turns malformed it keeps the documents before the first fault.
///
/// The eager route reads the stream from the end of the last of them, so where the fault is
/// placed, the documents jq reads after resuming and the end marker are that route's own. A
/// number or literal directly before the fault is left to it too: jq never reads one the fault's
/// own byte completes (`1 2 3}` is `1 2` and then the error, [`bare_token_lost_to_fault`]).
#[cfg(test)]
pub(super) fn lazy_json_scan(raw: &str) -> LazyScan {
    let mut chunk = lazy_json_scan_chunk(raw, 0, usize::MAX);
    // The prefix is kept for the whole run; the stream's full count of documents is not.
    chunk.spans.shrink_to_fit();
    LazyScan {
        spans: chunk.spans,
        clean: chunk.end == ChunkEnd::Done,
    }
}

/// How far a [`LazyChunk`] got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChunkEnd {
    /// The chunk's documents are clean and more text follows them.
    More,
    /// The chunk's documents are clean and are the last of the stream.
    Done,
    /// A fault, a BOM, a document too deep to convert lazily or a disagreement between the two
    /// parsers follows the chunk's documents (or, with none, starts the text).
    Fault,
}

/// The documents [`lazy_json_scan_chunk`] found, and what follows them.
pub(super) struct LazyChunk {
    pub(super) spans: Vec<(usize, usize)>,
    pub(super) end: ChunkEnd,
    /// The fault is only that the text ends inside a container or string: more text may complete it
    /// (#7023). A text read in windows reads on and scans again; the whole text has nothing to read.
    pub(super) open_tail: bool,
}

/// [`lazy_json_scan`] a piece at a time (#5856): the documents of `raw` from byte `from`, a
/// document start or white space before one, up to the first that ends `budget` bytes or more on.
/// The scan of a stream is the sum of its chunks', each of which the two parsers check against each
/// other over the chunk's text alone, so a program that stops early pays for the chunks it read.
///
/// The first chunk (`from == 0`) also answers for a BOM and a text of white space only, which are
/// no lazy stream. A chunk never ends on a number or literal directly followed by another byte
/// (`split_json_values_until`): that byte may be a fault that takes it, which the eager reader is
/// the one to decide.
pub(super) fn lazy_json_scan_chunk(raw: &str, from: usize, budget: usize) -> LazyChunk {
    let none = LazyChunk {
        spans: Vec::new(),
        end: ChunkEnd::Fault,
        open_tail: false,
    };
    if from == 0 && (raw.starts_with('\u{feff}') || raw.trim().is_empty()) {
        return none;
    }
    let bytes = raw.as_bytes();
    let stop_at = from.saturating_add(budget);
    // #7260: a run of containers of plain text is found and checked in one pass each, where the
    // splitter and then serde read every document. Both would agree with it: such a container ends
    // where its brackets match, and serde reads it whole.
    let (mut spans, plain_end, plain_stopped) = plain_container_prefix(raw, from, stop_at);
    let (more, split_error, stopped) = if plain_stopped {
        (Vec::new(), None, true)
    } else if bytes[plain_end..]
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        // The text ends with the run: what the splitter answers there.
        (Vec::new(), None, false)
    } else {
        split_json_values_until(bytes, plain_end, stop_at)
    };
    let checked = spans.len();
    spans.extend(more);
    #[cfg(test)]
    LAZY_BYTES_SCANNED.with(|n| n.set(n.get() + spans.last().map_or(0, |&(_, end)| end - from)));
    let mut fault = split_error.is_some();
    // The splitter's fault is at a container or string that the text does not finish.
    let mut open_tail = split_error.is_some_and(|at| matches!(bytes[at], b'{' | b'[' | b'"'));
    // Where the two parsers stop agreeing on a document's end, the stream stops being lazy.
    if let (Some(&(first, _)), Some(&(_, last))) = (spans.get(checked), spans.last()) {
        let mut stream = serde_json::Deserializer::from_str(&raw[first..last])
            .into_iter::<serde::de::IgnoredAny>();
        let agreed = spans[checked..]
            .iter()
            .take_while(|&&(_, end)| {
                stream.next().is_some_and(|value| value.is_ok())
                    && first + stream.byte_offset() == end
            })
            .count();
        if checked + agreed < spans.len() {
            fault = true;
            open_tail = false;
            spans.truncate(checked + agreed);
        }
    }
    // #7758: serde's `IgnoredAny` reads a `\u` escape without looking at the code it names, so a
    // high surrogate with no low one after it, which jq's parser refuses, passed both parsers and
    // queued a document whose conversion then failed uncatchably (and a key with one converted
    // to its source span). It ends the lazy prefix: the eager reader names jq's fault, catchable
    // by the read that reaches it, and reads on after it as jq does. The one pass declines every
    // lone surrogate escape (`plain_value_end`), so only the documents after its run are looked at.
    if let (Some(&(first, _)), Some(&(_, last))) = (spans.get(checked), spans.last()) {
        if let Some(at) = jq::jq_refused_escape_offset(&bytes[first..last]) {
            let clean = spans[checked..]
                .iter()
                .take_while(|&&(_, end)| end <= first + at)
                .count();
            fault = true;
            open_tail = false;
            spans.truncate(checked + clean);
        }
    }
    // A document too deep to convert lazily ends the lazy prefix there.
    // The documents the one pass checked are no deeper than it follows, which is within the limit.
    const _: () = assert!(jq::PLAIN_END_MAX_DEPTH <= LAZY_JSON_MAX_DEPTH);
    let shallow = checked
        + spans[checked..]
            .iter()
            .take_while(|&&(start, end)| {
                end - start <= LAZY_JSON_SHALLOW_LEN
                    || json_depth_at_most(&bytes[start..end], LAZY_JSON_MAX_DEPTH)
            })
            .count();
    if shallow < spans.len() {
        fault = true;
        open_tail = false;
        spans.truncate(shallow);
    }
    if fault {
        // The last document before a fault, when it is a number or literal, is the eager route's
        // to decide: the fault's own byte may complete it, and jq then never reads it.
        if let Some(&(start, _)) = spans.last() {
            if !matches!(bytes[start], b'{' | b'[' | b'"') {
                spans.pop();
            }
        }
    }
    let end = if fault {
        ChunkEnd::Fault
    } else if stopped
        && spans.last().is_some_and(|&(_, last)| {
            bytes[last..]
                .iter()
                .any(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        })
    {
        ChunkEnd::More
    } else {
        ChunkEnd::Done
    };
    LazyChunk {
        spans,
        end,
        open_tail: open_tail && fault,
    }
}
