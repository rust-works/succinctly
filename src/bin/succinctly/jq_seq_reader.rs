//! Real jq's `--seq` reader, modelled closely enough to reproduce its
//! `jq: ignoring parse error: ...` stderr diagnostics (#1723).
//!
//! #1525 implemented one of jq's message templates -- the one for content
//! with no RS byte anywhere, where jq's reader never syncs onto anything
//! ([`super::jq_runner::seq_no_rs_byte_warning`]). Every *other* template
//! needs to know **where jq's own reader gave up**, which is what this
//! module answers.
//!
//! **Why a state machine rather than a classification table.** Several
//! earlier attempts tried to map "what is wrong with this record" onto
//! jq's wording and found no consistent rule -- the same malformed record
//! draws different messages depending on whether jq hit real EOF, an RS
//! byte, or an ordinary byte first. There is no table because the message
//! is not a property of the record; it is a property of the *moment of
//! detection*. Modelling jq's `scan()` loop reproduces all of them, and
//! the message is then composed from three facts:
//!
//! | detected on | rendering |
//! |---|---|
//! | an ordinary byte | `{category} at line L, column C (need RS to resync)` |
//! | real EOF | `{category} at EOF at line L, column C` |
//! | an RS byte | `Truncated value` (or `Potentially truncated top-level numeric value`) |
//!
//! Positions are jq's cursor at the moment of detection: 0-based columns
//! counting **raw bytes**, never reset per record or per input file.
//!
//! **`(need RS to resync)` is wording, not behaviour.** jq's own
//! `jv_parse.c` sets `JV_PARSER_WAITING_FOR_RS` and *then* calls
//! `parser_reset()`, which assigns `JV_PARSER_NORMAL` straight back over
//! it -- so the resync the message promises never happens and parsing
//! resumes at the very next byte. That is why one record can produce
//! several warnings (`\x1enot valid json\n` produces three) and why
//! `\x1e} 5\n` still prints `5`. The bug is reproduced here deliberately,
//! per ADR-0018's bug-for-bug default; the ordering of those two lines is
//! the whole reason this module resets instead of skipping.
//!
//! Derived by reading jq 1.7.1's `src/jv_parse.c` (`scan`, `parse_token`,
//! `check_literal`, `found_string`, `jv_parser_next`) and verified
//! case-by-case against the pinned `/usr/bin/jq`. The source enumerates
//! the categories; the binary decides what is actually emitted.
//!
//! Besides diagnostics, the same state machine reports the byte ranges of
//! values jq hands to its caller.  Keeping those two paths together matters:
//! a value which looks complete to a token scanner can still be discarded by
//! the scan call that discovers a malformed suffix (notably `1,2`).
//!
//! **Every byte of every file is read, as in jq 1.8.2 (#7718).** jq 1.7.1's
//! caller (`jq_util_input_next_input`, `src/util.c`) took the refill that
//! reached the end of the last file for the end of the stream (`is_last`), so
//! an empty record that was the first thing that call scanned (`jv_parser_next`'s
//! message-less return) ended the whole stream silently, and the records
//! behind it were never read (#2998): `\x1e1\n\x1etrue` printed only `1`. jq
//! 1.8.2 reports the end only once the last file is closed, one refill later
//! (jqlang/jq#3279, commit 4e3088f), so the buffer that holds the last bytes is
//! never the final one: the final buffer is always the empty one read after
//! them. The reader follows 1.8.2 there -- an empty record never ends the
//! stream, under a malformed BOM that empty buffer's `parser_reset` wipes what
//! the EOF branch would report ([`Reader::suppress_eof_warning`]), and under `-s`
//! the EOF branch reports in the call that reads the stream, before the array
//! is handed on. What 1.7.1 answers for the *position* after the last input
//! is kept (#7607): [`final_buffer_start`] still places 1.7.1's final buffer for
//! that.
//!
//! **1.7.1's `is_last` local decides `--seq -s`'s error location (#2947/#3003).**
//! Under `-s` nothing is dropped, but whether a later runtime error can
//! name `file:line` or must say `<unknown>` is again a question about
//! *which call* did what: the slurped array keeps its position iff the
//! call that performed the terminal refill returns it without first
//! returning an error -- which an error in the final buffer prevents, and
//! which the EOF branch prevents unless the buffer's last byte completed a
//! value and so ended the call before that branch ran. See
//! [`SeqStreamWalk::slurp_position_lost`] for the full derivation.

use crate::cli::front_matter::UTF8_BOM;
use crate::cli::jq_reader_profile::JQ_READER;
use crate::cli::jq_runner::reader_model::{Fgets, JQ_LINE_READS};

// #7718: the reader reads every record, as jq 1.8.2 does (the module's comment above). There is no
// code for jq 1.7.1's end at an empty record, so the profile may not ask for it.
const _: () = assert!(JQ_READER.seq_reads_every_record);

const ASCII_RS: u8 = 0x1e;

/// jq 1.7.1's `main` line for a `--seq` parse error it skips
/// (`fprintf(stderr, "jq: ignoring parse error: %s\n", ...)`), for the
/// parse error `body`. The one spelling of it: the reader's warnings, #1525's
/// no-RS-byte template and the driver's deferred warning (#3201) all use it.
pub(crate) fn ignored_parse_error(body: &str) -> String {
    format!("jq: ignoring parse error: {body}")
}

/// jq's `fgets` chunks over one source, as their lengths in order: each
/// ends just after a newline or after [`JQ_READER.read_len`](JQ_READER) bytes, whichever
/// comes first. The rule is the reader model's [`Fgets`] (#7987), shared by
/// [`final_buffer_start`] and [`refill_boundaries`] (#3200).
pub(crate) fn fgets_chunk_lens(raw: &[u8]) -> impl Iterator<Item = usize> + '_ {
    fgets_reads(raw).map(|read| read.len)
}

/// [`fgets_chunk_lens`] with whether each chunk ends at a newline: the reader model's [`Fgets`]
/// reads of one source, in order.
pub(crate) fn fgets_reads(raw: &[u8]) -> impl Iterator<Item = Fgets> + '_ {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        let read = Fgets::of(&raw[pos..], JQ_READER.read_len)?;
        pos += read.len;
        Some(read)
    })
}

/// `bytes` read as a C string, up to its first NUL: what jq's number parser reads of a token
/// (`check_literal` hands `tokenbuf` to `jv_number_with_literal`, which takes its `strlen`). A bare
/// token holds no NUL (#7966), so only an open string's bytes an RS asks about can hold one. Shared
/// by both ports of `check_literal` (#7340).
pub(crate) fn c_string(bytes: &[u8]) -> &[u8] {
    &bytes[..find_byte(0, bytes).unwrap_or(bytes.len())]
}

/// The absolute offsets, ascending, at which jq starts a `jv_parser_next`
/// that the reader's own byte loop does not already reset at: each source
/// after the first, since jq refills one file at a time (#3002), and, with
/// `size_limit`, each refill after a full [`JQ_READER.read_len`](JQ_READER)-byte chunk that
/// did not end on a newline (#3200). A chunk ending on a newline needs no
/// entry, since the reader resets as it scans the newline. A chunk ending at
/// its source's own end needs none either: the next source's start is
/// already here, and at the stream's end it is the empty final buffer,
/// which [`Reader::suppress_eof_warning`] covers.
fn refill_boundaries(raw_bytes: &[(Option<usize>, Vec<u8>)], size_limit: bool) -> Vec<usize> {
    let mut boundaries = Vec::new();
    let ends = source_ends(raw_bytes);
    for (index, (_, raw)) in raw_bytes.iter().enumerate() {
        let source_start = ends[index] - raw.len();
        if index > 0 {
            boundaries.push(source_start);
        }
        if size_limit {
            let mut chunk_end = 0usize;
            for read in fgets_reads(raw) {
                chunk_end += read.len;
                if read.fills(JQ_READER.read_len) && !read.newline && chunk_end < raw.len() {
                    boundaries.push(source_start + chunk_end);
                }
            }
        }
    }
    boundaries
}

/// [`Reader::yielded_at`]'s marker for a value jq's EOF branch yields.
const YIELDED_AT_EOF: usize = usize::MAX;

/// The offset [`walk_stream_collecting_at`] gives a warning of jq's EOF branch: met after every
/// byte of every file, so after every file that did not open.
pub(crate) const AT_EOF: usize = YIELDED_AT_EOF;

/// jq's `(source index, line)` for each yield offset (ascending, as
/// [`Reader::yielded_at`] records them), per jq 1.7.1's `src/util.c`:
/// `jq_util_input_read_more` names the file it is reading and bumps
/// `current_line` for every `fgets` chunk holding a newline, and a value is
/// reported with whatever those were when it was yielded (#3250).
///
/// So the file is the one holding the yielding byte -- a string or container
/// yields on its own closing byte, which is why `"x"` at the very end of one
/// file belongs to that file, not the next -- and the line counts every
/// newline up to the end of the [`fgets_chunk_lens`] chunk holding that
/// byte, since the whole chunk was read before any of it was parsed. A value
/// yielded by the EOF branch is named after the last source, with all of
/// its newlines. (jq would name a last file operand it failed to open
/// there; `get_inputs` doesn't reach this walk with one.)
fn value_locations(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    yielded_at: &[usize],
) -> Vec<(usize, usize)> {
    let ends = source_ends(raw_bytes);
    let last_source = raw_bytes.len().saturating_sub(1);
    // The source being walked, its chunks still unread, how far they have
    // been read, and the newlines in them.
    let mut source = usize::MAX;
    let mut chunks = fgets_chunk_lens(&[]);
    let mut chunk_end = 0usize;
    let mut newlines = 0usize;
    let mut out = Vec::with_capacity(yielded_at.len());
    for &at in yielded_at {
        let (index, local) = if at == YIELDED_AT_EOF {
            (last_source, usize::MAX)
        } else {
            let index = ends.partition_point(|&end| end <= at).min(last_source);
            (index, at - (ends[index] - raw_bytes[index].1.len()))
        };
        let raw: &[u8] = raw_bytes.get(index).map_or(&[], |(_, raw)| raw.as_slice());
        if index != source {
            source = index;
            chunks = fgets_chunk_lens(raw);
            chunk_end = 0;
            // #7260: a resumed stream's first source starts that many line breaks in.
            newlines = if index == 0 { seeded_line_base() } else { 0 };
        }
        // Read chunks until the one holding `local` has been read.
        while chunk_end <= local {
            let Some(len) = chunks.next() else { break };
            chunk_end += len;
            if raw[chunk_end - 1] == b'\n' {
                newlines += 1;
            }
        }
        out.push((index, newlines));
    }
    out
}

/// Where jq's `fgets`-chunked *final* buffer begins, as a raw byte offset
/// into the whole concatenated raw stream (all sources, in order).
///
/// `read_more` (`jq_util_input_read_more`, `src/util.c`) calls `fgets` on a
/// [`JQ_READER.read_len`](JQ_READER)+1-byte buffer, so a chunk ends at a newline or after
/// [`JQ_READER.read_len`](JQ_READER) bytes, whichever comes first -- and `feof` is set
/// only by an `fgets` that actually ran out of input, so a chunk ending on
/// a newline or filling the buffer exactly is followed by one more
/// (possibly empty) buffer. jq refills one *file* at a time, so chunking
/// restarts at the last source's own start; that is also what keeps an
/// empty (or newline-free) trailing source from inheriting an earlier
/// source's chunk boundary.
///
/// The positions jq 1.7.1 names after the last input hang off "does offset X fall in jq's last
/// buffer" (#7607): `-s`'s EOF-location answer ([`SeqStreamWalk::slurp_position_lost`]) and the
/// `<unknown>` of an EOF report raised after the last value ([`Reader::fault_position_lost`]). What
/// is read no longer does: jq 1.8.2 reads one more, empty, buffer after this one, and the reader
/// follows it (#7718; 1.7.1 ended a non-slurp stream at an empty record that was this buffer's
/// first event, #2998). Returns the stream's own total length when the final buffer is
/// empty, so a caller comparing `offset >= final_buffer_start` correctly
/// finds nothing: no real offset ever reaches the stream's own length --
/// and `final_buffer_start == total` is how that emptiness is read back.
///
/// `total` is the stream's byte length, which [`walk_stream`] already
/// has from its own `boundaries` walk; a second `Vec`-of-lengths reduction
/// over the same sources on every call was pure waste.
fn final_buffer_start(raw_bytes: &[(Option<usize>, Vec<u8>)], total: usize) -> usize {
    let last: &[u8] = raw_bytes.last().map_or(&[], |(_, raw)| raw.as_slice());
    let last_start = total - last.len();
    let mut chunk_start = 0usize;
    let mut final_chunk = None;
    for len in fgets_chunk_lens(last) {
        final_chunk = Some((chunk_start, len));
        chunk_start += len;
    }
    let final_chunk = final_chunk.map(|(start, len)| (start, len, last[start + len - 1] == b'\n'));
    last_start + final_buffer_start_after(final_chunk, last.len())
}

/// [`final_buffer_start`] for a stream of `total` bytes whose last source's last chunk holding data
/// is `final_chunk` (`(start, len)`, and whether it ends at a newline), found as the chunks were.
fn final_buffer_start_after(final_chunk: Option<(usize, usize, bool)>, total: usize) -> usize {
    match final_chunk {
        // An empty last source is itself the (empty) final buffer.
        None => total,
        // The last chunk holding data. An `fgets` that stopped on a
        // newline or on the size limit has not reached EOF yet, so an
        // *empty* buffer follows and that one is final; otherwise this
        // chunk is.
        Some((start, len, newline)) => {
            if (Fgets { len, newline }).meets_end(JQ_READER.read_len) {
                start
            } else {
                total
            }
        }
    }
}

/// What jq's `jv_parser_set_buf` consumes as a leading BOM, over all
/// sources concatenated.
///
/// jq consumes the matching *prefix* byte by byte, so a partial BOM is
/// eaten even though it never completes one. Those bytes never reach the
/// scanner, so they never advance a column either -- getting this wrong
/// shifts every position in the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BomPrefix {
    /// Bytes jq swallowed before parsing began.
    consumed: usize,
    /// A prefix that started a BOM and then contradicted it. jq flags this
    /// (`bom_strip_position = 0xff`) and thereafter re-runs `parser_reset`
    /// at the top of every `jv_parser_next` -- which, through the same
    /// clobber described above, leaves the parser in `Normal` rather than
    /// `WaitingForRs`. So a malformed BOM makes jq read the bytes before
    /// the first RS as a record, where it would normally discard them.
    pub(crate) malformed: bool,
}

/// Every byte takes part, a NUL included: jq 1.7.1 never saw the bytes from a NUL to the end of an
/// `fgets` read with no newline, but the reader does not reproduce that (#7966), so `EF BB` then NUL
/// is a malformed BOM. `consumed` is the offset the scanner starts at.
pub(crate) fn bom_prefix(raw_bytes: &[(Option<usize>, Vec<u8>)]) -> BomPrefix {
    // How many BOM bytes have matched, and where the source being read starts (an absolute offset).
    let mut matched = 0;
    let mut source_start = 0usize;
    for (_, raw) in raw_bytes {
        for (index, &byte) in raw.iter().enumerate() {
            if matched == UTF8_BOM.len() || byte != UTF8_BOM[matched] {
                // A mismatch at offset 0 just means "no BOM here"; one after a
                // partial match is the malformed case. Running out of input
                // mid-BOM is neither -- jq is still waiting for the rest.
                return BomPrefix {
                    consumed: source_start + index,
                    malformed: matched > 0 && matched < UTF8_BOM.len(),
                };
            }
            matched += 1;
        }
        source_start += raw.len();
    }
    BomPrefix {
        consumed: source_start,
        malformed: false,
    }
}

/// Each source's exclusive end offset in the concatenation of all of
/// them, in order -- which is also where the next source starts. The one
/// definition of those offsets for the walk's boundaries, its value
/// locations ([`value_locations`]) and `-R`'s line remap.
pub(crate) fn source_ends<S: AsRef<[u8]>>(sources: &[(Option<usize>, S)]) -> Vec<usize> {
    sources
        .iter()
        .scan(0usize, |end, (_, raw)| {
            *end += raw.as_ref().len();
            Some(*end)
        })
        .collect()
}

/// Every byte of the input stream, as jq's scanner sees it: all sources
/// concatenated, with [`bom_prefix`]'s bytes already removed.
///
/// The byte-at-a-time statement of what [`NoRsScan`] counts, which the tests hold it to (#7263,
/// #7260).
#[cfg(test)]
pub(crate) fn stream_bytes(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
) -> impl Iterator<Item = u8> + '_ {
    raw_bytes
        .iter()
        .flat_map(|(_, raw)| raw.iter().copied())
        .skip(bom_prefix(raw_bytes).consumed)
}

/// Move `line` and `column` past `span` as jq's reader counts them, a byte at a time: a newline
/// starts the next line at column 0, and every other byte is a column (#7263). `span` holds no
/// RS byte; the callers stop at one. One definition for the walk's discarded bytes and
/// [`super::jq_runner`]'s no-RS-byte position, which must agree.
pub(crate) fn advance_position(span: &[u8], line: &mut usize, column: &mut usize) {
    match rfind_byte(b'\n', span) {
        Some(last) => {
            *line += span.iter().filter(|&&b| b == b'\n').count();
            *column = span.len() - last - 1;
        }
        None => *column += span.len(),
    }
}

/// The bytes [`find_byte`] and [`rfind_byte`] test at once: a block with no match costs one
/// comparison per byte with no branch (an OR of bytes, not a short-circuiting `||`), which the
/// compiler vectorizes.
const SEARCH_BLOCK: usize = 64;

/// The bytes [`find_byte`] reads one at a time before it takes blocks: a match this near costs no
/// block, which keeps a stream of short lines (one `fgets` chunk each) as cheap as it was.
const SEARCH_HEAD: usize = 16;

/// The offset of the first `needle` in `hay` (#7263): the first [`SEARCH_HEAD`] bytes one at a
/// time, then a [`SEARCH_BLOCK`] at a time, where only the block that holds it is searched a byte
/// at a time.
pub(crate) fn find_byte(needle: u8, hay: &[u8]) -> Option<usize> {
    let head = hay.len().min(SEARCH_HEAD);
    if let Some(at) = hay[..head].iter().position(|&b| b == needle) {
        return Some(at);
    }
    let mut start = head;
    for block in hay[head..].chunks(SEARCH_BLOCK) {
        if block
            .iter()
            .fold(0u8, |seen, &b| seen | u8::from(b == needle))
            != 0
        {
            return block.iter().position(|&b| b == needle).map(|at| start + at);
        }
        start += block.len();
    }
    None
}

/// jq's reader over a `--seq` stream before it has seen an RS (#1525's template), read a piece at a
/// time (#7260): the line and column it stands at, which is where `Unfinished abandoned text at EOF`
/// is reported when the stream ends without one. jq's parser counts the bytes it is handed while it
/// waits for an RS and does nothing else with them, so this is all it holds of them, and a stream with
/// no RS need not be held to be answered.
///
/// The bytes are fed a source at a time, each in pieces that start where one of jq's `fgets` reads
/// starts ([`JQ_READER.read_len`](JQ_READER)); [`NoRsScan::feed`] says how far it read, which is
/// always such a start, so the caller keeps the rest in front of the next piece. Every byte of a
/// read is counted, the bytes after a NUL in a read with no newline included (#7966); a BOM, whole
/// or a prefix of one, is consumed at the stream's front and not counted ([`bom_prefix`]). The one
/// definition of the position: [`super::jq_runner`]'s whole-stream answer feeds every source whole,
/// and the windowed `--seq` route feeds a file it does not hold.
pub(crate) struct NoRsScan {
    line: usize,
    column: usize,
    /// How many bytes of a BOM the stream's front has matched, while it may still be one.
    bom_matched: usize,
    bom_open: bool,
}

impl Default for NoRsScan {
    fn default() -> Self {
        Self {
            line: 1,
            column: 0,
            bom_matched: 0,
            bom_open: true,
        }
    }
}

impl NoRsScan {
    /// Reads `bytes`, the next bytes of a source from the start of one of jq's reads, through the last
    /// read that ends in them (all of them when `end`: they run to the source's end, where jq's last
    /// read of it ends). The bytes read, or `None` once jq's reader would stop waiting for an RS: it
    /// sees one, or the stream opens with a malformed BOM, which leaves its parser reading
    /// ([`BomPrefix::malformed`]). Each source starts a read of its own.
    pub(crate) fn feed(&mut self, bytes: &[u8], end: bool) -> Option<usize> {
        let upto = if end {
            bytes.len()
        } else {
            // Reads start after a newline and then every JQ_READER.read_len bytes along a line;
            // `bytes` starts at one, so the line in it after its last newline starts at one too.
            let line_start = rfind_byte(b'\n', bytes).map_or(0, |at| at + 1);
            JQ_LINE_READS.start_before(line_start, bytes.len())
        };
        self.visible(&bytes[..upto])?;
        Some(upto)
    }

    /// Bytes jq's parser is handed, in order.
    fn visible(&mut self, mut bytes: &[u8]) -> Option<()> {
        while self.bom_open {
            let Some(&byte) = bytes.first() else {
                return Some(());
            };
            if self.bom_matched == UTF8_BOM.len() || byte != UTF8_BOM[self.bom_matched] {
                self.bom_open = false;
                if self.bom_matched > 0 && self.bom_matched < UTF8_BOM.len() {
                    return None;
                }
            } else {
                self.bom_matched += 1;
                bytes = &bytes[1..];
            }
        }
        if find_byte(ASCII_RS, bytes).is_some() {
            return None;
        }
        advance_position(bytes, &mut self.line, &mut self.column);
        Some(())
    }

    /// The 1-based line and the column jq's reader stands at after what was fed.
    pub(crate) fn position(&self) -> (usize, usize) {
        (self.line, self.column)
    }
}

/// The offset of the last `needle` in `hay`, as [`find_byte`] finds the first.
fn rfind_byte(needle: u8, hay: &[u8]) -> Option<usize> {
    let mut end = hay.len();
    for block in hay.rchunks(SEARCH_BLOCK) {
        let start = end - block.len();
        if block
            .iter()
            .fold(0u8, |seen, &b| seen | u8::from(b == needle))
            != 0
        {
            return block
                .iter()
                .rposition(|&b| b == needle)
                .map(|at| start + at);
        }
        end = start;
    }
    None
}

/// jq's own reader over this `--seq` stream's raw bytes: the one walk that
/// decides every `jq: ignoring parse error: ...` line (handed to `emit`, in
/// order), the values jq yields ([`SeqStreamWalk::values`]) and `-s`'s EOF
/// location ([`SeqStreamWalk::slurp_position_lost`]). A caller that wants
/// only the values or the location passes a no-op `emit`.
///
/// A sink rather than a `Vec`: an adversarial stream can warn once per
/// byte, and collecting those first cost ~140x the input in peak RSS
/// (2 MB of `}` measured at 286 MB, against jq's 2.4 MB). Streaming them
/// keeps the reader flat.
///
/// `slurp` decides one position: the `<unknown>` of an EOF report raised after
/// the last value, which only a run without `-s` can name ([`Reader::fault_position_lost`]).
/// The walk's other answer, [`SeqStreamWalk::slurp_position_lost`], is
/// computed either way and only read under `-s`. (jq 1.7.1's non-slurp driver
/// could also end the stream at an empty record in its final buffer, #2998;
/// jq 1.8.2's does not, and the walk follows it, #7718.)
pub(crate) fn walk_stream(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
    emit: &mut dyn FnMut(&str),
) -> SeqStreamWalk {
    walk_stream_collecting(raw_bytes, slurp, false, Tail::Opened, emit)
}

/// [`walk_stream`], also recording each diagnostic as a [`SeqFault`] when `collect_faults` is
/// set (#5640): `-n`'s `input`/`inputs` raise what a plain run only warns about, and need the
/// message with where the reader stood. Off by default, because a stream can warn once per
/// byte and the faults would be held in memory (see the note on [`walk_stream`]).
pub(crate) fn walk_stream_collecting(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
    collect_faults: bool,
    tail: Tail,
    emit: &mut dyn FnMut(&str),
) -> SeqStreamWalk {
    walk_stream_placing(raw_bytes, slurp, collect_faults, tail, &mut |warning, _| {
        emit(warning);
    })
}

/// [`walk_stream_collecting`], handing `emit` with each warning the absolute offset of the byte
/// jq's reader met it on, or [`AT_EOF`] for the EOF branch's report (#6589). The tests' oracle for
/// the reader model's `--seq` walks, which the routes read through since #7987's step 10a.
#[cfg(test)]
pub(crate) fn walk_stream_collecting_at(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
    collect_faults: bool,
    tail: Tail,
    emit: &mut dyn FnMut(&str, usize),
) -> SeqStreamWalk {
    walk_stream_placing(raw_bytes, slurp, collect_faults, tail, emit)
}

/// The guards of [`plain_record_sequence`], as data so that a test can drop one and show the
/// check unsound without it (#6501). Each closes one way for a stream of valid records to still
/// not be clean; the shipped check has all three ([`PlainGuards::ALL`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlainGuards {
    /// The stream starts on an RS: bytes before the first RS are discarded by jq's reader without a
    /// word (`WaitingForRs`), so `false\n` is no value at all.
    pub(crate) starts_on_rs: bool,
    /// The stream ends on a newline: a last record with none after it ends in the EOF branch, which
    /// warns on a number with nothing after it (`\x1e12.5`), and jq 1.7.1 dropped such a record
    /// (#2998, which jq 1.8.2 and the reader no longer do, #7718). The record guard below rejects
    /// the same streams, but only after the check has read every record before the last: this one
    /// is a precheck that fails them first.
    pub(crate) ends_on_newline: bool,
    /// Every record ends on a newline: an RS straight after a number or a literal is a truncation
    /// warning (`\x1e1\x1e`).
    pub(crate) record_ends_on_newline: bool,
}

impl PlainGuards {
    /// What the runner asks.
    pub(crate) const ALL: Self = Self {
        starts_on_rs: true,
        ends_on_newline: true,
        record_ends_on_newline: true,
    };
}

/// Whether `raw` is RFC 7464's own framing, every record `RS value LF` with `value` one RFC 8259
/// document (#6501). One-way: `true` claims [`walk_stream`] finds the stream clean, one
/// value per record and every RS between them; `false` claims nothing, and the walk decides.
///
/// Sound because the strict validator accepts a subset of what jq's parser does (every RFC number,
/// narrower strings, literals and structure, and a depth limit of 128 under jq's), so a record that
/// passes draws no diagnostic, and the three [`PlainGuards`] close the ways valid records can still
/// leave the stream unclean. The walk is a byte-at-a-time model of jq's reader (about 200 MB/s);
/// the validator runs at about 1 GB/s. The caller's UTF-8 and byte-order-mark gate stays in front.
///
/// The last record is read first: a stream that fails does so most often at its end (a truncated
/// tail, a record that is not RFC 8259), and the check then costs one record, not a pass over every
/// record before it. The verdict does not depend on the order.
///
/// Not complete on purpose: a stream with a blank line between records, a record that is not
/// RFC 8259 (`nan`, a leading zero) or one jq reads with a warning keeps the walk.
pub(crate) fn plain_record_sequence(raw: &[u8], guards: PlainGuards) -> bool {
    if guards.starts_on_rs && raw.first() != Some(&ASCII_RS) {
        return false;
    }
    if guards.ends_on_newline && raw.last() != Some(&b'\n') {
        return false;
    }
    // The record after the last RS (the whole stream when it holds none).
    let last = raw.rsplit(|&b| b == ASCII_RS).next().unwrap_or(raw);
    if !PlainRecords::record_ok(last, guards) {
        return false;
    }
    PlainRecords::new(guards).finish_with(raw)
}

/// [`plain_record_sequence`] over a stream fed in pieces (#7082): the same verdict for the same
/// bytes however they are cut, which a test holds it to, with the memory of the biggest record
/// and not of the stream. It is the only definition of the framing: the whole-slice function above
/// is this checker run over one piece.
pub(crate) struct PlainRecords {
    guards: PlainGuards,
    /// The bytes of the record in progress that earlier pieces held.
    record: Vec<u8>,
    /// The first byte of the stream has been seen.
    started: bool,
    /// An RS has been seen: the record in progress is the one it opened.
    opened: bool,
    /// How many records were checked and found plain.
    records: usize,
    /// The last byte fed.
    last: Option<u8>,
}

impl PlainRecords {
    pub(crate) fn new(guards: PlainGuards) -> Self {
        Self {
            guards,
            record: Vec::new(),
            started: false,
            opened: false,
            records: 0,
            last: None,
        }
    }

    /// One record's verdict: ends on a newline when the guard says so, and is one RFC 8259 document.
    /// The validator takes only valid UTF-8 (in a string, and nothing but ASCII outside one), so a
    /// stream of records that pass is valid UTF-8 whole: an RS is a character of its own, which no
    /// multi-byte sequence holds. A test holds the checker to that.
    pub(crate) fn record_ok(record: &[u8], guards: PlainGuards) -> bool {
        (!guards.record_ends_on_newline || record.last() == Some(&b'\n'))
            && succinctly::json::validate::validate(record).is_ok()
    }

    /// How many bytes of the record in progress earlier pieces held.
    #[cfg_attr(not(unix), allow(dead_code))] // the windowed `--seq` reads are Unix only
    pub(crate) fn pending_len(&self) -> usize {
        self.record.len()
    }

    /// The next piece of the stream. `false` means the stream is not plain, whatever follows.
    #[cfg_attr(not(unix), allow(dead_code))] // the windowed `--seq` reads are Unix only
    pub(crate) fn feed(&mut self, piece: &[u8]) -> bool {
        self.step(piece, false)
    }

    /// The last piece of the stream (possibly empty): whether the whole stream was plain.
    pub(crate) fn finish_with(mut self, piece: &[u8]) -> bool {
        self.step(piece, true) && self.records > 0
    }

    fn step(&mut self, piece: &[u8], is_last: bool) -> bool {
        if piece.is_empty() && !is_last {
            return true;
        }
        if !self.started && !piece.is_empty() {
            self.started = true;
            if self.guards.starts_on_rs && piece[0] != ASCII_RS {
                return false;
            }
        }
        if let Some(&last) = piece.last() {
            self.last = Some(last);
        }
        let mut from = 0;
        while let Some(at) = piece[from..].iter().position(|&b| b == ASCII_RS) {
            let at = from + at;
            // The record this RS ends. A stream that starts on its first RS has nothing before it:
            // no record, where bytes before it are one (the `starts_on_rs` guard turns those down).
            let nothing_before = !self.opened && self.record.is_empty() && at == 0;
            if !nothing_before && !self.close(&piece[from..at]) {
                return false;
            }
            self.opened = true;
            from = at + 1;
        }
        let rest = &piece[from..];
        if !is_last {
            self.record.extend_from_slice(rest);
            return true;
        }
        // The record after the last RS, which is the whole stream when it holds none.
        (!self.guards.ends_on_newline || self.last == Some(b'\n')) && self.close(rest)
    }

    /// The record that `tail` ends, with what earlier pieces held of it.
    fn close(&mut self, tail: &[u8]) -> bool {
        let ok = if self.record.is_empty() {
            Self::record_ok(tail, self.guards)
        } else {
            self.record.extend_from_slice(tail);
            Self::record_ok(&self.record, self.guards)
        };
        self.record.clear();
        self.records += usize::from(ok);
        ok
    }
}

/// A stream that jq's reader walks as it walks `tail` read after `lines` line breaks of RFC 7464's own
/// framing (#7164): a pipe is read a window at a time while its records are `RS value LF`, and the rest of
/// it, from the first record that is not, is walked by the reader that reads a stream whole.
///
/// After such a record jq's reader stands at the start of a line, in `Normal` (an RS is a record of its
/// own there, where at the start of a stream it only opens one), with nothing pending, and its `fgets` chunks start afresh at the line break. So the
/// bytes from there are read as they are read after an RS and `lines` line breaks, each a chunk of its
/// own: every line, value, warning and position rule comes out as in the whole stream, the column too (it
/// is 0 at a line's start). Nothing before the tail yields a value or a warning. The one other state the
/// reader carries over a clean record is the stale byte of its token buffer, which
/// [`token_byte_after`] finds and [`seed_token_byte`] gives the walk.
///
/// `lines` of 0 is a tail that is the whole stream (no record was clean), read as it is.
pub(crate) fn resumed_stream(lines: usize, tail: Vec<u8>) -> Vec<u8> {
    if lines == 0 {
        return tail;
    }
    let mut stream = resumed_front(lines, tail.len());
    stream.extend_from_slice(&tail);
    stream
}

/// The front of a [`resumed_stream`] after `lines` line breaks, with room for `tail` more bytes, so a
/// reader can read the tail straight in behind it rather than read it and copy it (#7262): a tail can be
/// most of a big stream. Empty for `lines` of 0, where the tail is the stream.
///
/// The room is asked for, not required: room no allocation can hold (the length of a sparse file of
/// terabytes) is not reserved, and the reader grows the stream as it reads, whose failure is reported as
/// the read's own error where an allocation that must succeed would abort the process.
pub(crate) fn resumed_front(lines: usize, tail: usize) -> Vec<u8> {
    let front = if lines == 0 { 0 } else { 1 + lines };
    let mut stream = Vec::new();
    if stream
        .try_reserve_exact(front.saturating_add(tail))
        .is_err()
    {
        stream.reserve_exact(front);
    }
    if lines > 0 {
        stream.push(ASCII_RS);
        stream.resize(front, b'\n');
    }
    stream
}

/// [`resumed_front`] with one line break, and the line breaks it stands for besides (#7260), which
/// [`seed_line_base`] gives the walks of the stream: the front of a stream resumed after a million
/// records was a megabyte of line breaks, which every walk of it read a chunk at a time (some 200
/// instructions each). An RS and a line break put jq's reader where the RS and all of them do, at a
/// line start in `Normal` with its `fgets` reads starting afresh; only the count of lines differs.
pub(crate) fn resumed_front_counted(lines: usize, tail: usize) -> (Vec<u8>, usize) {
    (resumed_front(lines.min(1), tail), lines.saturating_sub(1))
}

/// [`resumed_stream`] with [`resumed_front_counted`]'s front (#7260): the bytes and the line breaks
/// they stand for besides.
#[cfg(test)]
pub(crate) fn resumed_stream_counted(lines: usize, tail: Vec<u8>) -> (Vec<u8>, usize) {
    let (mut stream, base) = resumed_front_counted(lines, tail.len());
    stream.extend_from_slice(&tail);
    (stream, base)
}

thread_local! {
    /// The line breaks the first source of every walk made on this thread from now on is taken to
    /// start after ([`seed_line_base`]).
    static SEEDED_LINE_BASE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Starts the first source of every walk made on this thread from now on `lines` line breaks into the
/// stream (#7260): a stream resumed with [`resumed_front_counted`]'s front, whose line breaks it does
/// not hold. Its warnings count them in their lines, and its values in theirs.
pub(crate) fn seed_line_base(lines: usize) {
    SEEDED_LINE_BASE.with(|seed| seed.set(lines));
}

/// What [`seed_line_base`] set: 0 for a stream that is not resumed.
pub(crate) fn seeded_line_base() -> usize {
    SEEDED_LINE_BASE.with(std::cell::Cell::get)
}

/// The byte jq's token buffer holds at index 1 once its reader has read `records`, a run of records
/// that each are one RFC 8259 document (#7164), or `None` when they wrote none there (a buffer that
/// never grew, or one only tokens of a byte or less filled). `check_literal` reads it for a bare `n`
/// ([`Reader::token_buf`]), so it is all a reader resumed after them ([`resumed_stream`]) needs of the
/// tokens before.
///
/// The last token that wrote index 1 decides, so the records are read from their end: a number writes
/// its second byte, or the NUL jq ends a one-byte number with; a literal writes its second byte; a
/// string of two bytes or more writes the second byte of the text it decodes to, or the second byte it
/// held when that is one byte ([`decode_string_in_place`]). A string of a byte or less, white space,
/// structure and RS write nothing there. A test holds this to the reader's own buffer.
// Read only by the `--seq` file probe, which is Unix-only, since the old gate that read it everywhere
// went in #7987 step 10b.
#[cfg(any(unix, test))]
pub(crate) fn token_byte_after(records: &[u8]) -> Option<u8> {
    let mut end = records.len();
    while end > 0 {
        let byte = records[end - 1];
        if byte == b'"' {
            // The quote that opens the string: one with an even run of backslashes before it.
            let mut open = end - 1;
            loop {
                open = records[..open].iter().rposition(|&b| b == b'"')?;
                let escapes = records[..open]
                    .iter()
                    .rev()
                    .take_while(|&&b| b == b'\\')
                    .count();
                if escapes % 2 == 0 {
                    break;
                }
            }
            let text = &records[open + 1..end - 1];
            if text.len() >= 2 {
                let mut token = text.to_vec();
                // The records are RFC 8259, so the decode does not fail.
                let _ = decode_string_in_place(&mut token);
                return Some(token[1]);
            }
            end = open;
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.') {
            let start = records[..end]
                .iter()
                .rposition(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.')))
                .map_or(0, |at| at + 1);
            let token = &records[start..end];
            // A one-byte number is NUL-terminated over index 1; the token holds the byte it was found by.
            return Some(if token.len() == 1 { 0 } else { token[1] });
        } else {
            end -= 1;
        }
    }
    None
}

thread_local! {
    /// The byte the token buffer of every reader made on this thread starts with at index 1
    /// ([`seed_token_byte`]).
    static SEEDED_TOKEN_BYTE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// Starts the token buffer of every reader made on this thread from now on with `byte` at index 1
/// (#7164): the walks of a [`resumed_stream`] read on from the records before its tail, whose last
/// token left it there ([`token_byte_after`]). `None` starts them empty, as a stream's own start does.
pub(crate) fn seed_token_byte(byte: Option<u8>) {
    SEEDED_TOKEN_BYTE.with(|seed| seed.set(byte));
}

/// What follows the last of the files a walk reads (#6588): a file that did not open means jq's
/// reader asks that file for more before it is at its end, so the refill that sets `is_last` is
/// the empty one at the missing file, and the last opened file's last chunk is not the final
/// buffer: [`final_buffer_start`] is the stream's end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tail {
    /// The last file is the last source: its last chunk is the final buffer.
    Opened,
    /// A file that did not open follows the last file that did.
    UnopenedFollows,
}

impl Tail {
    pub(crate) fn of(unopened_follows: bool) -> Self {
        if unopened_follows {
            Self::UnopenedFollows
        } else {
            Self::Opened
        }
    }
}

/// Whether the walk discards the bytes before an RS one at a time, as it did before #7263, rather
/// than a run at a time: off in the shipped build, and a switch in the tests, which hold the two
/// to the same answers.
mod discards {
    #[cfg(test)]
    std::thread_local! {
        static BYTEWISE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[cfg(not(test))]
    #[inline(always)]
    pub(super) fn bytewise() -> bool {
        false
    }

    #[cfg(test)]
    pub(super) fn bytewise() -> bool {
        BYTEWISE.with(std::cell::Cell::get)
    }

    /// Run `f` with the walk discarding a byte at a time.
    #[cfg(test)]
    pub(super) fn bytewise_in<T>(f: impl FnOnce() -> T) -> T {
        /// Clears the switch when dropped, so a closure that panics leaves it off for the rest
        /// of the test thread.
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                BYTEWISE.with(|on| on.set(false));
            }
        }
        BYTEWISE.with(|on| on.set(true));
        let _reset = Reset;
        f()
    }
}

fn walk_stream_placing(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
    collect_faults: bool,
    tail: Tail,
    emit: &mut dyn FnMut(&str, usize),
) -> SeqStreamWalk {
    let bom = bom_prefix(raw_bytes);
    let mut reader = Reader::new(bom, emit);
    // #7260: a resumed stream stands that many line breaks into the stream it resumes.
    reader.line += seeded_line_base();
    reader.collect_faults = collect_faults;
    // jq refills its reader one file at a time, so each source after the
    // first begins its own `jv_parser_next` -- whose malformed-BOM reset the
    // walk must reproduce (#3002). The offsets are the sources' absolute
    // boundaries (the end of each but the last, i.e. the start of each
    // subsequent one), matching the undecorated
    // numbering. The last of these ends is the stream's whole length,
    // reused below instead of a second `.sum()` over the same sources --
    // both `final_buffer_start` and the EOF answer need it.
    let total = source_ends(raw_bytes).last().copied().unwrap_or(0);
    // With a malformed BOM jq re-runs `parser_reset` at the top of *every*
    // `jv_parser_next`, and each `fgets` refill starts one: resets after a
    // newline happen as the reader scans it, and a refill after a full
    // 4095-byte chunk with no newline is one more (#3200).
    let boundaries = refill_boundaries(raw_bytes, bom.malformed);
    // #6588: past a last file that did not open, the final buffer is the empty one read there.
    let final_buffer_start = if tail == Tail::UnopenedFollows {
        total
    } else {
        final_buffer_start(raw_bytes, total)
    };
    reader.final_buffer_start = final_buffer_start;
    reader.total = total;
    // The call for the *empty* final buffer resets as well, wiping the accumulated state before the
    // EOF branch can report on it, so no `at EOF` warning survives. jq 1.8.2's final buffer is always
    // that empty one (#7718); jq 1.7.1's held data unless the last chunk ended on a newline or filled
    // the buffer exactly, and reported there.
    reader.suppress_eof_warning = bom.malformed;
    reader.slurp = slurp;
    // One buffer, so `run` can look ahead; only a multi-source stream is copied into one.
    let combined: std::borrow::Cow<'_, [u8]> = match raw_bytes {
        [(_, only)] => std::borrow::Cow::Borrowed(only.as_slice()),
        _ => std::borrow::Cow::Owned(
            raw_bytes
                .iter()
                .flat_map(|(_, raw)| raw.iter().copied())
                .collect(),
        ),
    };
    reader.run(&combined, bom.consumed, &boundaries);
    // The same pass answers `--seq -s`'s EOF-location question; see the
    // field's docs for the rule. `final_buffer_start == total` is how
    // [`final_buffer_start`] spells an *empty* final buffer.
    let slurp_position_lost = reader.warned_in_final_buffer
        || (reader.last_warning_at_eof
            && !(reader.last_byte_yielded_value && final_buffer_start < total));
    let faults = if collect_faults {
        let at: Vec<usize> = reader.faults.iter().map(|fault| fault.at).collect();
        value_locations(raw_bytes, &at)
            .into_iter()
            .zip(std::mem::take(&mut reader.faults))
            .map(|((source, line), fault)| SeqFault {
                body: fault.body,
                values_before: fault.values_before,
                source,
                line,
                position_lost: fault.position_lost,
            })
            .collect()
    } else {
        Vec::new()
    };
    // Only non-slurp output names a location per value; `-s` would throw this pass away.
    let locations = if slurp {
        Vec::new()
    } else {
        debug_assert_eq!(reader.yielded_at.len(), reader.values.len());
        value_locations(raw_bytes, &reader.yielded_at)
    };
    SeqStreamWalk {
        faults,
        slurp_position_lost,
        locations,
        values: reader.values,
        after_array: Vec::new(),
    }
}

impl SeqStreamWalk {
    /// A non-slurped walk of the whole stream that another reader made (#7987, step 10a: the reader
    /// model's, `jq_runner::model_seq::walk_whole`): its values with where each was yielded, and
    /// the faults it recorded.
    pub(crate) fn placed(
        values: Vec<(usize, usize)>,
        locations: Vec<(usize, usize)>,
        faults: Vec<SeqFault>,
    ) -> Self {
        debug_assert_eq!(values.len(), locations.len(), "one location per value");
        Self {
            faults,
            slurp_position_lost: false,
            values,
            locations,
            after_array: Vec::new(),
        }
    }

    /// [`placed`](Self::placed) under `-s`: the values in the array, the faults met before it was
    /// returned, whether its position was lost, and the faults met after it.
    pub(crate) fn slurped(
        values: Vec<(usize, usize)>,
        faults: Vec<SeqFault>,
        slurp_position_lost: bool,
        after_array: Vec<SeqFault>,
    ) -> Self {
        Self {
            faults,
            slurp_position_lost,
            values,
            locations: Vec::new(),
            after_array,
        }
    }
}

/// One diagnostic of the `--seq` reader: what jq prints as `jq: ignoring parse error: <body>`
/// and what `input`/`inputs` raise as an error (#5640).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeqFault {
    /// The parse error's text, without the `jq: ignoring parse error: ` prefix.
    pub(crate) body: String,
    /// How many values the reader had yielded before it met the fault.
    pub(crate) values_before: usize,
    /// jq's `(source index, line)` for the fault, by the same rule as a value's (#3250).
    pub(crate) source: usize,
    pub(crate) line: usize,
    /// Whether jq has lost its position by the time it raises the fault, so the error names
    /// `<unknown>` where it would name `file:line`: the EOF report jq defers to the read after
    /// the one that returned the stream's last value (see [`Reader::fault_position_lost`]).
    pub(crate) position_lost: bool,
}

/// What one raw-byte walk over a `--seq` stream ([`walk_stream`])
/// answers -- the warnings go to its `emit` as it runs; the values and
/// `-s`'s location come back here -- so a caller that needs several of them
/// pays for the walk once.
pub(crate) struct SeqStreamWalk {
    /// Every diagnostic the walk reported, in order, when [`walk_stream_collecting`] was asked
    /// to record them (#5640); empty otherwise.
    pub(crate) faults: Vec<SeqFault>,
    /// Whether `--seq -s`'s runtime-error location is lost entirely -- real
    /// jq answering `(at <unknown>)` where it would otherwise name a file
    /// and line (#1542/#1550/#1568/#2947/#3003). Only meaningful under
    /// `-s`; a non-slurp stream carries a location per value instead.
    ///
    /// jq 1.7.1's answer, kept where what is *read* follows jq 1.8.2 (#7718):
    /// 1.8.2 never forgets the file name, so it always names one (#7607).
    ///
    /// **The mechanism, from jq 1.7.1's own `src/util.c`.** `<unknown>` is
    /// not a property of the trailing record at all:
    /// `jq_util_input_get_position` renders it whenever `current_filename`
    /// is not a string, and the only thing that clears that field is
    /// `jq_util_input_read_more` closing the stream it was already standing
    /// on -- which it does on entry, but *only* when that stream is already
    /// at `feof`, and then immediately re-sets the field if another file
    /// follows. So the question reduces to: does jq call `read_more` one
    /// more time after the input is exhausted, *before* the slurped array
    /// is handed to the filter?
    ///
    /// `jq_util_input_next_input` keeps `is_last` -- "did this call perform
    /// the refill that set `feof`" -- in a **local**, reset on every call.
    /// Under `-s` a value never returns early (it is appended to `slurped`);
    /// only a parser **error** does, and an early `return` makes `main` call
    /// back in with `is_last` at 0 again, so that re-entered call is forced
    /// through one more `read_more`, which closes the stream. The slurped
    /// array therefore reaches the filter with the filename intact iff the
    /// call that performed the terminal refill exits through its own
    /// `while (!is_last || has_more)` condition -- iff it returns no error.
    ///
    /// **Which errors are fatal, then, is decided by jq's `fgets`
    /// chunking**: an error detected on a chunk that still has a refill
    /// behind it (or a next file to open) survives; only one detected while
    /// jq is working on the stream's **final buffer** leaves nothing to
    /// refill from. `read_more` calls `fgets(buf, sizeof(buf), f)` on a
    /// `char buf[4096]`, so a chunk ends at a newline or after 4095 bytes,
    /// whichever comes first (see [`final_buffer_start`]) -- and `feof` is
    /// set only by an `fgets` that actually ran out of input, which is why
    /// a chunk ending on a newline, or filling the buffer exactly, is
    /// followed by one more (empty) buffer, where a truncation is finally
    /// reported `at EOF`.
    ///
    /// **The EOF branch is not always reached in that call (#3003).**
    /// `jv_parser_next` returns the moment `scan()` completes a top-level
    /// value; if that happens on the final buffer's *last* byte, the buffer
    /// is fully consumed (`has_more == 0`), the loop exits, and the array
    /// is dispatched -- the `Unfinished JSON term at EOF` for whatever that
    /// byte opened is only detected by the *next* `next_input` call, after
    /// the filter already ran with the position intact (which is also why
    /// real jq prints the runtime error *before* that warning). A number or
    /// keyword is completed by the byte after it, so `\x1e1{` and
    /// `\x1etrue"` keep `file:0`; a string or container completes on its
    /// own last byte, so `\x1e"a"{` and `\x1e{}{` still scan the `{` in the
    /// same call, fall into the EOF branch there, and lose it.
    ///
    /// Hence the rule, all of it read off the same scan that produces the
    /// diagnostics: lost iff a mid-stream error was detected in the final
    /// buffer, or the EOF branch reported one and that branch ran in the
    /// terminal-refill call -- i.e. unless the final buffer is non-empty and
    /// its last byte's scan handed a value over.
    ///
    /// Worked examples, all oracle-verified against jq 1.7.1 -- note that
    /// the record text is identical within each pair, and only the bytes
    /// *after* the failure differ:
    ///
    /// ```text
    /// \x1e[0,]        error on `]` @4, final buffer starts at 0    => <unknown>
    /// \x1e[0,]\n      error on `]` @4, final buffer starts at 6    => file:1
    /// \x1e0\x1e       error on RS  @2, final buffer starts at 0    => <unknown>
    /// \x1e0\x1e\n     error on RS  @2, final buffer starts at 4    => file:1
    /// \x1e"unterm\n   error at EOF, final buffer empty             => <unknown>
    /// \x1e1{          `{` yields 1 on the last byte; EOF error later => file:0
    /// \x1e"a"{        `"` yields "a", `{` scanned in-call; EOF error => <unknown>
    /// \x1e[0,]\x1e1{  error on `]` @4 in the final buffer           => <unknown>
    /// \x1e1}\n\x1e2{  error on `}` @2, before the final buffer @4   => file:1
    /// ```
    ///
    /// The buffer size is observable, not a detail: `\x1e[0,]` padded with
    /// spaces to 4094 bytes answers `<unknown>`, and one byte more answers
    /// `file:0`, because at 4095 `fgets` stops on the size limit rather
    /// than on EOF, so a further (empty) buffer follows. The same boundary
    /// cuts the other way for `\x1e` + spaces + `1{`: 4094 and 4096 bytes
    /// keep `file:0`, 4095 loses it -- an empty final buffer has no last
    /// byte to complete anything on.
    ///
    /// The `\x1e"unterm\n` row is why a newline cannot simply be read as
    /// "recovery": it restores the position after a record jq has
    /// *finished* rejecting, but a newline swallowed by an unterminated
    /// string is just more string, and the failure still lands at EOF, in
    /// the final buffer.
    ///
    /// Three shapes fall out of this rule rather than needing their own
    /// cases, each oracle-verified:
    ///
    /// - **No RS byte anywhere.** RFC 7464 requires every record to start
    ///   with one, so jq's reader never syncs onto anything and reports
    ///   `Unfinished abandoned text at EOF` -- an error, in the final
    ///   buffer, for *any* content including none at all. A lone empty
    ///   file therefore answers `<unknown>` too.
    /// - **An empty trailing file after real content.** It is opened,
    ///   which re-sets `current_filename` and zeroes the line, and
    ///   contributes no bytes to fail on -- so `a.json` holding `\x1e[0,]`
    ///   and an empty `b.json` reports `b.json:0`, not `<unknown>`.
    ///   Measuring the final buffer from the *last file's* start, not the
    ///   stream's, is what gets this right.
    /// - **A malformed record earlier in the stream**, resynced by a later
    ///   valid record (#1542): its error is not in the final buffer, so the
    ///   position is intact.
    ///
    /// Raw bytes, before the UTF-8 substitution `get_inputs` applies, for
    /// the same reason `seq_no_rs_byte_warning` takes them: an invalid byte
    /// becomes a 3-byte U+FFFD, which both moves every offset and changes
    /// what the reader sees. `\x80` substitutes to `EF BF BD`, whose first
    /// two bytes are a *malformed* BOM prefix -- which flips the reader out
    /// of `WaitingForRs` and makes it read the replacement character as a
    /// record. Handing it the normalized string answered `<unknown>` for
    /// `\x80\x1e`, where jq answers line 0.
    pub(crate) slurp_position_lost: bool,
    /// The byte range of every value jq yields, in order, as absolute
    /// offsets into the concatenated raw sources (BOM bytes counted, the
    /// numbering [`Reader::run`] uses). Every value of the stream: jq 1.8.2
    /// reads to the end, where 1.7.1 could end a non-slurp stream at an empty
    /// record (#2998, #7718).
    ///
    /// Raw, like everything else this walk answers (#3247). The values used
    /// to come from a second walk over the stream *after* UTF-8
    /// substitution, which rewrites the very bytes this reader decides on.
    /// A BOM prefix became a U+FFFD of another width, or an invalid lead
    /// byte became one that read as a malformed BOM (#3195/#3199). Outside
    /// a string, jq's short-tail rule could fold an invalid lead byte *and*
    /// the RS or whitespace after it into one U+FFFD, losing the next value
    /// (`\xe0\x1e"a"`). The caller substitutes each value's own slice
    /// instead. A value the reader accepted has invalid bytes only inside
    /// its strings, and substitution is scoped per string (#1743), so the
    /// result is the same as substituting the whole document.
    pub(crate) values: Vec<(usize, usize)>,
    /// Parallel to `values` (empty under `-s`): each one's `(source index,
    /// line)`, jq's
    /// `input_filename`/`input_line_number` and `(at file:line)` for it
    /// (#3250). jq reports where its reader stood when the value was
    /// *yielded* -- by its closing byte, or for a number or keyword by the
    /// delimiter after it -- not where the value ends: that byte's file, and
    /// the newlines of every `fgets` chunk read by then, the whole chunk
    /// holding it included ([`value_locations`]).
    pub(crate) locations: Vec<(usize, usize)>,
    /// Under `-s`, the faults met after the array was returned, which jq 1.7.1 raises in a call after
    /// the one that returned it (#3201, #3003): the reader model's walk (#7987, step 10a). Empty for
    /// the old walk, which reads them before the array as jq 1.8.2 does (#7718).
    pub(crate) after_array: Vec<SeqFault>,
}

/// [`SeqStreamWalk::slurp_position_lost`] on its own: literally
/// [`walk_stream`] with the warnings thrown away. The stderr
/// diagnostics and this question are the same walk, and the ordinary call
/// site runs it once and uses both answers rather than paying for a second
/// pass over the whole stream; this is for the `-s` call sites that run no
/// [`walk_stream`] of their own (#1525's no-RS-byte template, and
/// `--input-dsv`) but still need the location.
///
/// Takes the same raw, pre-UTF-8-substitution sources that function does,
/// and for the same reason -- a substituted byte is a 3-byte U+FFFD, which
/// moves every offset *and* can masquerade as a malformed BOM, whose
/// handling above changes what the reader treats as a record at all.
pub(crate) fn slurp_eof_position_lost(raw_bytes: &[(Option<usize>, Vec<u8>)]) -> bool {
    walk_stream(raw_bytes, true, &mut |_| {}).slurp_position_lost
}

/// The kinds jq's parser distinguishes while classifying a failure. It
/// tracks full values; only these distinctions affect which message fires
/// (`Object keys must be strings` needs `String`, the top-level truncated
/// number rule needs `Number`, and the rest only need "a value is here").
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    String,
    Number,
    /// `true`, `false`, `null`.
    Scalar,
    Array,
    Object,
}

/// One entry of jq's parser stack. `Key` is an object key awaiting its
/// value, which jq pushes on `:` and pops on `,`/`}`.
#[derive(Clone, Copy)]
enum Frame {
    Array { nonempty: bool },
    Object { nonempty: bool },
    Key,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Normal,
    Str,
    StrEscape,
    /// jq starts every `--seq` parse here, which is why content before the
    /// first RS byte is discarded without a word.
    WaitingForRs,
}

#[derive(PartialEq, Eq)]
enum Cls {
    Literal,
    Whitespace,
    Structure,
    Quote,
    /// A NUL, which jq master's `classify` refuses (#7966, [`succinctly::jq::INVALID_CHARACTER`]).
    Invalid,
}

fn classify(c: u8) -> Cls {
    match c {
        b' ' | b'\t' | b'\r' | b'\n' => Cls::Whitespace,
        b'"' => Cls::Quote,
        b'[' | b',' | b']' | b'{' | b':' | b'}' => Cls::Structure,
        0 => Cls::Invalid,
        _ => Cls::Literal,
    }
}

/// A diagnostic as the [`Reader`] records it, before [`value_locations`] gives it a place.
struct RecordedFault {
    body: String,
    values_before: usize,
    position_lost: bool,
    /// The offset the reader stood at, or [`YIELDED_AT_EOF`] for the EOF branch.
    at: usize,
}

/// Where [`Reader::run_to`] stopped: the next byte, the next of `boundaries`, and the offset just
/// past the last byte it scanned (where the EOF branch stands).
#[derive(Clone, Copy, Debug, Default)]
struct RunAt {
    boundary: usize,
    eof_offset: usize,
    offset: usize,
}

impl RunAt {
    fn from(skip: usize) -> Self {
        Self {
            offset: skip,
            ..Self::default()
        }
    }
}

struct Reader<'a> {
    line: usize,
    column: usize,
    st: St,
    stack: Vec<Frame>,
    /// jq's `tokenbuf`/`tokenpos`, modelled as a buffer that is *not* cleared when the token is.
    /// jq 1.7.1's `check_literal` read `tokenbuf[1]` without checking `tokenpos`, so a one-byte
    /// `n` token was classified against whatever the previous token left at index 1 (an earlier
    /// `iu` token made it "Invalid literal", and before any token had written index 1 it was
    /// uninitialised heap, #7256). jq 1.8.2 tests `tokenpos > 1` first (jqlang/jq#3324), and so
    /// does [`Reader::check_literal`] since #7525: a bare `n` is always "Invalid numeric literal".
    /// What an earlier token left at index 1 therefore no longer decides anything, though the
    /// buffer, the bytes a resumed reader is seeded with ([`token_byte_after`]) and the test that
    /// holds the two together still model it.
    token_buf: Vec<u8>,
    token_len: usize,
    next: Option<Kind>,
    last_ch_was_ws: bool,
    /// A malformed BOM makes jq re-run `parser_reset` at the top of every
    /// `jv_parser_next`. That call returns on each value, on each error,
    /// and when the buffer runs out -- and jq refills one `fgets` chunk at a
    /// time, up to a newline or 4095 bytes -- so under this flag the parser
    /// is wiped after every value, every newline, and every size-limit
    /// refill ([`refill_boundaries`], #3200) as well. An unterminated string therefore stops swallowing
    /// the rest of the stream, and `\x1e9"-si-\n` reports on `-si-`
    /// because emitting `9` dropped the string it had just opened.
    resets_per_call: bool,
    /// Set by [`Reader::check_done`] when a value was handed off, which is
    /// one of the points jq's reader returns at.
    produced_value: bool,
    /// The byte offset currently being scanned. `check_literal` finishes
    /// before its delimiter, while strings and containers finish on the
    /// current byte, so the completion site records the precise end here.
    offset: usize,
    value_start: Option<usize>,
    value_end: usize,
    /// A value is only committed after its entire `scan()` call succeeds.
    /// jq therefore drops the tentative `1` in `1,2`, but has already handed
    /// off the `1` in `1 {invalid}` when the space scan completed.
    completed: Option<(usize, usize)>,
    values: Vec<(usize, usize)>,
    /// Parallel to `values`: the absolute offset of the byte whose scan
    /// yielded each one, or [`YIELDED_AT_EOF`] for jq's EOF branch. jq names
    /// a value's position from where its reader stood *then* (#3250).
    yielded_at: Vec<usize>,
    /// See [`walk_stream`]: a malformed BOM plus the empty final `fgets`
    /// buffer jq 1.8.2 always reads last (#7718) means jq's own EOF report is
    /// wiped before it is written. It models jq's reset at that empty buffer,
    /// so [`Reader::finish`] yields no value either: the reset wipes a number
    /// or literal still waiting for the byte after it (`\xef\xbb1 2` is `1`
    /// alone), and the value walk is this walk.
    suppress_eof_warning: bool,
    /// Whether the most recent [`Reader::warn`] came from [`Reader::finish`],
    /// jq's EOF branch. `finish` warns at most once and runs last, so this
    /// is also "did the EOF branch report anything". Tracked rather than
    /// inferred from the offset: a stream whose bytes are *all* consumed as
    /// a BOM prefix scans nothing at all, so the running offset never
    /// leaves 0 and cannot stand in for "at the end".
    last_warning_at_eof: bool,
    /// Set once the byte loop is done, so [`Reader::warn`] can tell jq's
    /// EOF branch apart from a mid-stream detection.
    at_eof: bool,
    /// The raw offset where jq's final `fgets` buffer begins (see
    /// [`final_buffer_start`]). [`walk_stream`] always sets it; the
    /// `usize::MAX` it starts at is past every real offset, so a `Reader`
    /// built without it would silently skip the position rules that hang
    /// off it: `-s`'s EOF-location answer (#3003,
    /// [`SeqStreamWalk::slurp_position_lost`]) and
    /// [`Reader::fault_position_lost`], both jq 1.7.1's (#7607, #7718).
    final_buffer_start: usize,
    /// Whether a *mid-stream* warning (not the EOF branch's) was raised at
    /// an offset `>= final_buffer_start`. Under `-s` that is an early
    /// `return` out of the very `next_input` call that performed the
    /// terminal refill, which is what costs jq its position (#2947/#3003);
    /// see [`SeqStreamWalk::slurp_position_lost`].
    warned_in_final_buffer: bool,
    /// [`walk_stream`]'s `slurp`. jq 1.8.2's slurp loop reads the empty final
    /// buffer before it hands the array on, so the EOF branch's report is the
    /// reading call's, with its position, before the filter runs (#7718); jq
    /// 1.7.1 raised it in the call after when the last byte completed a value
    /// (#3201).
    slurp: bool,
    /// Whether scanning the stream's *last* byte handed a value to the
    /// caller -- jq's `jv_parser_next` returning `OK` with its buffer fully
    /// consumed, so `has_more == 0` and the EOF branch is never reached in
    /// that call (#3003). Captured per byte inside [`Reader::run`]'s loop:
    /// a value [`Reader::finish`] itself completes is not this.
    last_byte_yielded_value: bool,
    /// Whether [`Reader::emit_warning`] records each diagnostic (#5640); see
    /// [`walk_stream_collecting`].
    collect_faults: bool,
    /// The recorded diagnostics: the body and the number of values yielded before it.
    faults: Vec<RecordedFault>,
    /// The stream's whole length in bytes, for [`Reader::fault_position_lost`].
    total: usize,
    /// Each warning, with the offset it was met at ([`walk_stream_collecting_at`]).
    emit: &'a mut dyn FnMut(&str, usize),
}

impl<'a> Reader<'a> {
    fn new(bom: BomPrefix, emit: &'a mut dyn FnMut(&str, usize)) -> Self {
        Self {
            line: 1,
            column: 0,
            // A malformed BOM has already cost jq a `parser_reset`, so it
            // starts in `Normal` and reads pre-RS bytes as a record.
            st: if bom.malformed {
                St::Normal
            } else {
                St::WaitingForRs
            },
            stack: Vec::new(),
            // #7164: a resumed stream's reader has the byte the records before it left.
            token_buf: SEEDED_TOKEN_BYTE
                .with(std::cell::Cell::get)
                .map_or_else(Vec::new, |byte| vec![0, byte]),
            token_len: 0,
            next: None,
            last_ch_was_ws: false,
            resets_per_call: bom.malformed,
            produced_value: false,
            offset: 0,
            value_start: None,
            value_end: 0,
            completed: None,
            values: Vec::new(),
            yielded_at: Vec::new(),
            suppress_eof_warning: false,
            last_warning_at_eof: false,
            at_eof: false,
            final_buffer_start: usize::MAX,
            warned_in_final_buffer: false,
            slurp: false,
            last_byte_yielded_value: false,
            collect_faults: false,
            faults: Vec::new(),
            total: 0,
            emit,
        }
    }

    fn warn(&mut self, body: &str) {
        self.last_warning_at_eof = self.at_eof;
        if self.offset >= self.final_buffer_start && !self.at_eof {
            self.warned_in_final_buffer = true;
        }
        self.emit_warning(body);
    }

    /// Whether the diagnostic being reported now is raised with jq's position lost (#5640).
    ///
    /// Only the EOF branch's report can be: when the stream's last byte handed a value over, jq
    /// returns that value from its terminal refill and raises the report in the *next* read,
    /// after `read_more` has closed the stream (#3201, #3003) -- so `input` names `<unknown>`
    /// where it would name `file:line` for the same report raised in the reading call. A
    /// mid-stream fault is raised by the call that met it, position intact. That is jq 1.7.1's
    /// position, which jq 1.8.2 keeps the file name for (#7607). Never under `-s`, whose loop reads
    /// the stream to its end before it hands anything on (#7718), so the reading call raises it.
    fn fault_position_lost(&self) -> bool {
        !self.slurp
            && self.at_eof
            && self.last_byte_yielded_value
            && self.final_buffer_start < self.total
    }

    fn emit_warning(&mut self, body: &str) {
        let at = if self.at_eof { AT_EOF } else { self.offset };
        (self.emit)(&ignored_parse_error(body), at);
        if self.collect_faults {
            self.record_fault(body);
        }
    }

    /// Record a diagnostic for [`walk_stream_collecting`], with where the reader stands.
    fn record_fault(&mut self, body: &str) {
        self.faults.push(RecordedFault {
            body: body.to_string(),
            values_before: self.values.len(),
            position_lost: self.fault_position_lost(),
            at: if self.at_eof {
                YIELDED_AT_EOF
            } else {
                self.offset
            },
        });
    }

    /// jq's `parser_reset`. Note it restores `Normal` -- including over a
    /// `WaitingForRs` that jq's own error path has just assigned, which is
    /// the upstream bug this module reproduces: a malformed BOM starts the
    /// reader in `Normal` (see `Reader::new`) and nothing here ever assigns
    /// `WaitingForRs` again.
    fn reset(&mut self) {
        self.stack.clear();
        self.token_len = 0;
        self.next = None;
        self.st = St::Normal;
        self.value_start = None;
        self.completed = None;
    }

    /// Walk the stream's scanned bytes, applying the malformed-BOM
    /// `parser_reset` jq runs at the top of every `jv_parser_next`: at a
    /// value, a newline or an error as the bytes are scanned, and at each of
    /// `boundaries` ([`refill_boundaries`]).
    ///
    /// Those are where each source after the first begins, and (under a
    /// malformed BOM) where each full 4095-byte `fgets` chunk ends without a
    /// newline (#3200). jq refills its reader one *file* at a time, so a
    /// source boundary is another `jv_parser_next`, and its reset wipes
    /// whatever survived the previous source's scan
    /// (#3002) -- `EF BF` across two sources therefore vanishes where the
    /// same bytes in one buffer fail (`EF BF` then `1E` cleanly starts a new
    /// record, where `EF BF 1E` still reports `Truncated value`). Resetting
    /// on the first scanned byte at or after the boundary covers it; a
    /// boundary whose source yields no byte at all (an empty trailing file,
    /// or content eaten wholesale by the BOM prefix) still cost jq that
    /// refill, so its reset fires before the EOF branch instead.
    ///
    /// Walks `data` from `skip` (the bytes jq's BOM handling consumed, which are never scanned
    /// but are counted in every offset).
    fn run(&mut self, data: &[u8], skip: usize, boundaries: &[usize]) {
        let mut at = RunAt::from(skip);
        self.run_to(&mut at, data, data.len(), boundaries);
        self.run_end(&at, boundaries);
    }

    /// [`Reader::run`]'s byte loop over `data[at.offset..end]`, for a walk that is handed the stream as
    /// it is read (#7775): `at` is where it stopped, and `end` how far the bytes are known. A walk of the
    /// whole stream is one call with `end` its length.
    #[inline]
    fn run_to(&mut self, at: &mut RunAt, data: &[u8], known: usize, boundaries: &[usize]) {
        // Sliced, so the byte loop's bounds are the slice's own, as they were for the whole stream.
        let data = &data[..known];
        let RunAt {
            mut boundary,
            mut eof_offset,
            mut offset,
        } = *at;
        let limit = data.len();
        while offset < limit {
            let ch = data[offset];
            self.offset = offset;
            eof_offset = offset + 1;
            while boundary < boundaries.len() && boundaries[boundary] <= offset {
                if self.resets_per_call {
                    self.reset();
                }
                boundary += 1;
            }
            // #5674: a run of ordinary string bytes is `scan`'s `token_add` and a column each, and
            // nothing else -- no value completes, no diagnostic is raised, no line starts -- so it
            // is taken at once. Not under `resets_per_call`, which wipes the parser at the
            // `fgets` boundaries inside the run.
            if self.st == St::Str && !self.resets_per_call {
                let run = data[offset..limit]
                    .iter()
                    .position(|&b| matches!(b, b'"' | b'\\' | b'\n' | ASCII_RS))
                    .unwrap_or(limit - offset);
                if run > 0 {
                    self.token_add_all(&data[offset..offset + run]);
                    self.column += run;
                    self.last_ch_was_ws = false;
                    self.offset = offset + run - 1;
                    eof_offset = offset + run;
                    self.last_byte_yielded_value = false;
                    self.produced_value = false;
                    offset += run;
                    continue;
                }
            }
            offset += 1;
            if self.st == St::WaitingForRs {
                if ch == ASCII_RS {
                    self.column += 1;
                    self.st = St::Normal;
                    continue;
                }
                // #7263: jq discards each byte before an RS with a line or a column and nothing
                // else, so the run up to the next RS is taken at once, as #5674 takes a run of
                // string bytes. `resets_per_call` is never set here: `WaitingForRs` is assigned
                // only in `Reader::new`, and only for a BOM that is not malformed, while
                // `resets_per_call` is `bom.malformed`; `reset` only ever restores `Normal`. (Were
                // both set, a reset at an `fgets` boundary inside the run would put the parser
                // back to reading, and the run could not be taken at once.)
                debug_assert!(!self.resets_per_call);
                let end = if discards::bytewise() {
                    offset
                } else {
                    find_byte(ASCII_RS, &data[offset..limit]).map_or(limit, |at| offset + at)
                };
                advance_position(&data[offset - 1..end], &mut self.line, &mut self.column);
                self.offset = end - 1;
                eof_offset = end;
                offset = end;
                continue;
            }
            if self.st == St::Normal
                && self.stack.is_empty()
                && self.next.is_none()
                && self.token_len == 0
                && !ch.is_ascii_whitespace()
                && ch != ASCII_RS
            {
                self.value_start = Some(self.offset);
            }
            if let Err(category) = self.scan(ch) {
                let (line, column) = (self.line, self.column);
                if ch == ASCII_RS {
                    self.warn(&format!("{category} at line {line}, column {column}"));
                } else {
                    self.warn(&format!(
                        "{category} at line {line}, column {column} (need RS to resync)"
                    ));
                }
                self.reset();
            } else {
                self.flush_completed();
                if self.resets_per_call && (self.produced_value || ch == b'\n') {
                    self.reset();
                }
            }
            // Captured here, per byte, rather than read after the loop:
            // `finish` re-sets `produced_value` for a value jq's EOF branch
            // completes, which is not an `OK` return on the last byte
            // (#3003).
            self.last_byte_yielded_value = self.produced_value;
            self.produced_value = false;
        }
        *at = RunAt {
            boundary,
            eof_offset,
            offset,
        };
    }

    /// The end of [`Reader::run`]: what follows the stream's last byte, the EOF branch.
    fn run_end(&mut self, at: &RunAt, boundaries: &[usize]) {
        // A boundary with no scanned byte at or after it (a trailing source
        // that is empty or consumed wholesale by the BOM prefix) still cost
        // jq the refill and its reset -- with a malformed BOM that wipes the
        // pending token before the EOF branch can report on it, so an empty
        // terminal source reads `EF BF` as nothing at all.
        if self.resets_per_call {
            for _ in at.boundary..boundaries.len() {
                self.reset();
            }
        }
        self.offset = at.eof_offset;
        self.at_eof = true;
        self.finish();
    }

    fn flush_completed(&mut self) {
        if let Some(range) = self.completed.take() {
            self.values.push(range);
            self.yielded_at.push(if self.at_eof {
                YIELDED_AT_EOF
            } else {
                self.offset
            });
            self.produced_value = true;
        }
    }

    /// jq's `scan`.
    fn scan(&mut self, ch: u8) -> Result<(), &'static str> {
        self.column += 1;
        if ch == b'\n' {
            self.line += 1;
            self.column = 0;
        }

        if ch == ASCII_RS {
            if self.check_truncation() {
                // jq consults `check_literal` for its side effect here: a
                // pending *number* token becomes the value that makes this
                // the softer "potentially truncated" case, while anything
                // else (an unterminated string's contents, say) fails to
                // parse as a literal and collapses to "Truncated value".
                if self.check_literal().is_ok() && self.is_top_num() {
                    return Err("Potentially truncated top-level numeric value");
                }
                return Err("Truncated value");
            }
            self.check_literal()?;
            // Unreachable in practice, and kept because jq has it: a
            // completed top-level value is cleared by `check_done` the
            // moment it completes, so nothing is ever still pending here.
            if self.st == St::Normal && self.check_done() {
                return Ok(());
            }
            // jq's own "shouldn't happen" branch: `jv_parser_next` returns
            // a message-less invalid here (`parser_reset` then
            // `*out = jv_invalid()`), which jq 1.8.2's caller
            // (`jq_util_input_next_input`, `src/util.c`) reads past: it ends
            // only once the last file is closed. jq 1.7.1's ended the whole
            // stream here when this was the first event of the call that read
            // the last file's last bytes (#2998), and `input` raised `break`
            // (#5662); the reader follows 1.8.2 (#7718).
            self.reset();
            return Ok(());
        }

        self.last_ch_was_ws = false;
        if self.st == St::Normal {
            let cls = classify(ch);
            if cls == Cls::Whitespace {
                self.last_ch_was_ws = true;
            }
            if cls != Cls::Literal {
                self.check_literal()?;
                self.check_done();
            }
            match cls {
                Cls::Literal => self.token_add(ch),
                // A value the token before it completed is dropped with the fault (`reset`).
                Cls::Invalid => return Err(succinctly::jq::INVALID_CHARACTER),
                Cls::Whitespace => {}
                Cls::Quote => {
                    // As with `1[1]`, a pending scalar can be followed by
                    // an adjacent self-delimiting root string.
                    if self.stack.is_empty() && self.next.is_none() {
                        self.value_start = Some(self.offset);
                    }
                    self.st = St::Str;
                }
                Cls::Structure => self.token_structure(ch)?,
            }
            self.check_done();
        } else if ch == b'"' && self.st == St::Str {
            self.found_string()?;
            self.st = St::Normal;
            self.check_done();
        } else {
            self.token_add(ch);
            self.st = if ch == b'\\' && self.st == St::Str {
                St::StrEscape
            } else {
                St::Str
            };
        }
        Ok(())
    }

    /// [`Reader::token_add`] for each byte of `bytes`. The growth differs from byte-at-a-time
    /// (the buffer only ever holds zeros past `token_len` or bytes an earlier token left, in both),
    /// and `check_literal` reads nothing past index 1.
    fn token_add_all(&mut self, bytes: &[u8]) {
        let end = self.token_len + bytes.len();
        while end > self.token_buf.len() {
            self.token_buf.resize(self.token_buf.len() * 2 + 256, 0);
        }
        self.token_buf[self.token_len..end].copy_from_slice(bytes);
        self.token_len = end;
    }

    /// jq's `tokenadd`, including its growth policy -- the buffer only
    /// ever grows, which is what leaves stale bytes visible to
    /// `check_literal`.
    fn token_add(&mut self, ch: u8) {
        if self.token_len == self.token_buf.len() {
            self.token_buf.resize(self.token_buf.len() * 2 + 256, 0);
        }
        self.token_buf[self.token_len] = ch;
        self.token_len += 1;
    }

    /// jq's `seq_check_truncation`: whether an RS byte has arrived while
    /// something is still in flight. Trailing whitespace resolves it,
    /// which is why `\x1e1 \x1e` is clean but `\x1e1\x1e` is not.
    fn check_truncation(&self) -> bool {
        !self.last_ch_was_ws
            && (!self.stack.is_empty() || self.token_len > 0 || self.next == Some(Kind::Number))
    }

    fn is_top_num(&self) -> bool {
        self.stack.is_empty() && self.next == Some(Kind::Number)
    }

    /// jq's `parse_check_done`: a completed top-level value is handed to
    /// the caller and cleared. Modelling this is what makes `\x1e{}extra`
    /// report on `extra` rather than "Expected separator between values".
    fn check_done(&mut self) -> bool {
        if self.stack.is_empty() && self.next.is_some() {
            self.next = None;
            if let Some(start) = self.value_start.take() {
                self.completed = Some((start, self.value_end));
            }
            true
        } else {
            false
        }
    }

    /// jq's `value`.
    fn value(&mut self, kind: Kind) -> Result<(), &'static str> {
        if self.next.is_some() {
            return Err("Expected separator between values");
        }
        self.next = Some(kind);
        Ok(())
    }

    /// jq's `parse_token`.
    fn token_structure(&mut self, ch: u8) -> Result<(), &'static str> {
        match ch {
            b'[' | b'{' => {
                if self.stack.len() >= JQ_READER.max_depth {
                    return Err("Exceeds depth limit for parsing");
                }
                if self.next.is_some() {
                    return Err("Expected separator between values");
                }
                // A pending scalar can be followed immediately by a
                // self-delimiting root value (`1[1]`). Its completion was
                // queued earlier in this scan call; this delimiter begins
                // the next root value.
                if self.stack.is_empty() {
                    self.value_start = Some(self.offset);
                }
                self.stack.push(if ch == b'[' {
                    Frame::Array { nonempty: false }
                } else {
                    Frame::Object { nonempty: false }
                });
            }
            b':' => {
                let Some(kind) = self.next else {
                    return Err("Expected string key before ':'");
                };
                if !matches!(self.stack.last(), Some(Frame::Object { .. })) {
                    return Err("':' not as part of an object");
                }
                if kind != Kind::String {
                    return Err("Object keys must be strings");
                }
                self.stack.push(Frame::Key);
                self.next = None;
            }
            b',' => {
                if self.next.is_none() {
                    return Err("Expected value before ','");
                }
                match self.stack.last() {
                    // Same as the RS branch above: at the top level the
                    // pending value is already gone, so the `is_none`
                    // check has answered first. jq has the arm; so do we.
                    None => return Err("',' not as part of an object or array"),
                    Some(Frame::Array { .. }) => {
                        if let Some(Frame::Array { nonempty }) = self.stack.last_mut() {
                            *nonempty = true;
                        }
                    }
                    Some(Frame::Key) => {
                        self.stack.pop();
                        if let Some(Frame::Object { nonempty }) = self.stack.last_mut() {
                            *nonempty = true;
                        }
                    }
                    // Reached by input like `{"a", "b"}`.
                    Some(Frame::Object { .. }) => {
                        return Err("Objects must consist of key:value pairs")
                    }
                }
                self.next = None;
            }
            b']' => {
                let Some(Frame::Array { nonempty }) = self.stack.last().copied() else {
                    return Err("Unmatched ']'");
                };
                if self.next.is_some() {
                    self.next = None;
                } else if nonempty {
                    // Reached by input like `[1,2,3,]`.
                    return Err("Expected another array element");
                }
                self.stack.pop();
                self.next = Some(Kind::Array);
                self.value_end = self.offset + 1;
            }
            b'}' => {
                if self.stack.is_empty() {
                    return Err("Unmatched '}'");
                }
                if self.next.is_some() {
                    if !matches!(self.stack.last(), Some(Frame::Key)) {
                        return Err("Objects must consist of key:value pairs");
                    }
                    self.stack.pop();
                    if let Some(Frame::Object { nonempty }) = self.stack.last_mut() {
                        *nonempty = true;
                    }
                    self.next = None;
                } else {
                    match self.stack.last() {
                        Some(Frame::Object { nonempty }) => {
                            if *nonempty {
                                return Err("Expected another key-value pair");
                            }
                        }
                        _ => return Err("Unmatched '}'"),
                    }
                }
                self.stack.pop();
                self.next = Some(Kind::Object);
                self.value_end = self.offset + 1;
            }
            // Only `classify`'s `Structure` bytes reach this function.
            _ => {}
        }
        Ok(())
    }

    /// jq's `check_literal`.
    fn check_literal(&mut self) -> Result<(), &'static str> {
        if self.token_len == 0 {
            return Ok(());
        }
        // Only `t`, `f` and `nu` take the keyword path. A bare `n` (and so
        // `nan`) falls through to the number path, which is why `\x1en`
        // reports "Invalid numeric literal" and `\x1enul` reports
        // "Invalid literal", whatever an earlier token left in the buffer.
        let pattern: Option<&[u8]> = match self.token_buf[0] {
            b't' => Some(b"true"),
            b'f' => Some(b"false"),
            // jq 1.8.2 reads index 1 only when the token has one (`tokenpos > 1`, #7525);
            // 1.7.1 read whatever an earlier token left there.
            b'n' if self.token_len > 1 && self.token_buf[1] == b'u' => Some(b"null"),
            _ => None,
        };
        let kind = match pattern {
            Some(pattern) => {
                if &self.token_buf[..self.token_len] != pattern {
                    return Err("Invalid literal");
                }
                Kind::Scalar
            }
            None => {
                // jq NUL-terminates the token in place before handing it
                // to its number parser. That write is what scrubs the
                // stale byte read above: a one-character number token
                // zeroes index 1, so a later bare `n` is classified as a
                // number rather than against some earlier token's `u`.
                if self.token_len == self.token_buf.len() {
                    self.token_buf.resize(self.token_buf.len() * 2 + 256, 0);
                }
                self.token_buf[self.token_len] = 0;
                // ... and so reads it as a C string. A bare token holds no NUL (#7966), but an RS asks
                // whether an open string's bytes are a number, and those end at a NUL: `"-9` then
                // NUL is the number `-9`.
                let token = &self.token_buf[..self.token_len];
                let number = if self.st == St::Normal {
                    token
                } else {
                    c_string(token)
                };
                if !number_is_valid(number) {
                    return Err("Invalid numeric literal");
                }
                Kind::Number
            }
        };
        self.value(kind)?;
        self.value_end = self.offset;
        self.token_len = 0;
        Ok(())
    }

    /// jq's `found_string`: the escape validation, which is all that can raise a diagnostic, and
    /// the decode jq does in place over `tokenbuf` (#6513), in [`decode_string_in_place`]. What
    /// `check_literal` reads at index 1 afterwards is the second byte of the decoded text when it
    /// has two or more, and the byte the string held when it has one. See [`Reader::token_buf`].
    fn found_string(&mut self) -> Result<(), &'static str> {
        decode_string_in_place(&mut self.token_buf[..self.token_len])?;
        self.value(Kind::String)?;
        self.value_end = self.offset + 1;
        self.token_len = 0;
        Ok(())
    }

    /// jq's EOF branch in `jv_parser_next`. At most one diagnostic: jq
    /// sets `p->eof` before reaching any of these, so the reader never
    /// runs again.
    fn finish(&mut self) {
        if self.suppress_eof_warning {
            return;
        }
        let (line, column) = (self.line, self.column);
        if self.st == St::WaitingForRs {
            // #1525's template. The *stderr* call site never reaches this
            // -- `walk_stream` routes a stream with no RS byte to
            // `seq_no_rs_byte_warning` instead -- but
            // `slurp_eof_position_lost` does, and depends on it: this arm
            // is what makes an RS-less stream (down to an empty one, which
            // jq abandons just the same) answer `<unknown>` rather than a
            // position. Not dead code.
            self.warn(&format!(
                "Unfinished abandoned text at EOF at line {line}, column {column}"
            ));
            return;
        }
        if self.st != St::Normal {
            self.warn(&format!(
                "Unfinished string at EOF at line {line}, column {column}"
            ));
            return;
        }
        if let Err(category) = self.check_literal() {
            self.warn(&format!(
                "{category} at EOF at line {line}, column {column}"
            ));
            return;
        }
        if !self.stack.is_empty() {
            self.warn(&format!(
                "Unfinished JSON term at EOF at line {line}, column {column}"
            ));
            return;
        }
        if !self.last_ch_was_ws && self.next == Some(Kind::Number) {
            self.warn(&format!(
                "Potentially truncated top-level numeric value at EOF at line {line}, column {column}"
            ));
        } else {
            self.check_done();
            self.flush_completed();
        }
    }
}

/// The byte an escape of one character stands for (`\n` is a newline, `\/` a slash), which is
/// every escape but `\\u`.
fn simple_escape(escape: u8) -> Option<u8> {
    match escape {
        b'\\' | b'"' | b'/' => Some(escape),
        b'b' => Some(0x08),
        b'f' => Some(0x0c),
        b't' => Some(b'\t'),
        b'n' => Some(b'\n'),
        b'r' => Some(b'\r'),
        _ => None,
    }
}

/// jq's `found_string` over the bytes of a string token: the escape validation and the decode jq
/// does *in place* over `tokenbuf` (#6513), the one both `--seq` and `--stream` parsers share. The
/// text the string decodes to is written from index 0 and nothing clears what follows, so what
/// `check_literal` reads at index 1 afterwards is the second byte of the decoded text when it has
/// two or more, and the byte the string held when it has one: after `"a"` or the escape for `A` the
/// buffer reads `a` or `u`, after the escape for `U+00E9`, a lone surrogate or a pair it reads a
/// byte of the encoding. The diagnostic of the first fault is the error, and what was decoded
/// before it stays. A decoded escape is never longer than its text, so the write never passes the
/// read.
pub(crate) fn decode_string_in_place(token: &mut [u8]) -> Result<(), &'static str> {
    // The bytes before the first backslash or control byte decode to themselves.
    let mut i = token
        .iter()
        .position(|&c| c == b'\\' || c <= 0x1f)
        .unwrap_or(token.len());
    let mut out = i;
    while i < token.len() {
        let c = token[i];
        i += 1;
        if c != b'\\' {
            // jq compares a *signed* char, so only U+0000..=U+001F
            // qualifies -- bytes >= 0x80 are negative there and pass.
            if c <= 0x1f {
                return Err(
                    "Invalid string: control characters from U+0000 through U+001F must be escaped",
                );
            }
            token[out] = c;
            out += 1;
            continue;
        }
        // Unreachable: a trailing `\\` puts the scanner in `StrEscape`, so the next byte is
        // consumed as the escaped one and the string cannot end here. jq carries the arm anyway.
        if i >= token.len() {
            return Err("Expected escape character at end of string");
        }
        let escape = token[i];
        i += 1;
        if let Some(byte) = simple_escape(escape) {
            token[out] = byte;
            out += 1;
            continue;
        }
        if escape != b'u' {
            return Err("Invalid escape");
        }
        if i + 4 > token.len() {
            return Err("Invalid \\uXXXX escape");
        }
        let Some(mut codepoint) = unhex4(&token[i..i + 4]) else {
            return Err("Invalid characters in \\uXXXX escape");
        };
        i += 4;
        if (0xD800..=0xDBFF).contains(&codepoint) {
            if i + 6 > token.len() || token[i] != b'\\' || token[i + 1] != b'u' {
                return Err("Invalid \\uXXXX\\uXXXX surrogate pair escape");
            }
            match unhex4(&token[i + 2..i + 6]) {
                Some(low) if (0xDC00..=0xDFFF).contains(&low) => {
                    codepoint = 0x10000 + (((codepoint - 0xD800) << 10) | (low - 0xDC00));
                }
                _ => return Err("Invalid \\uXXXX\\uXXXX surrogate pair escape"),
            }
            i += 6;
        }
        debug_assert!(out + 4 <= token.len() || codepoint <= 0xffff);
        out += encode_utf8_unchecked(codepoint, &mut token[out..]);
        debug_assert!(out <= i);
    }
    Ok(())
}

/// jq's `jvp_utf8_encode`: `codepoint` as UTF-8 at the start of `out`, returning the length. It
/// takes a surrogate for a three-byte code point as any other (`U+DC00` is `ED B0 80`), which is
/// what [`Reader::found_string`] leaves in the token buffer.
fn encode_utf8_unchecked(codepoint: u32, out: &mut [u8]) -> usize {
    if codepoint <= 0x7f {
        out[0] = codepoint as u8;
        1
    } else if codepoint <= 0x7ff {
        out[0] = 0xc0 | (codepoint >> 6) as u8;
        out[1] = 0x80 | (codepoint & 0x3f) as u8;
        2
    } else if codepoint <= 0xffff {
        out[0] = 0xe0 | (codepoint >> 12) as u8;
        out[1] = 0x80 | ((codepoint >> 6) & 0x3f) as u8;
        out[2] = 0x80 | (codepoint & 0x3f) as u8;
        3
    } else {
        out[0] = 0xf0 | (codepoint >> 18) as u8;
        out[1] = 0x80 | ((codepoint >> 12) & 0x3f) as u8;
        out[2] = 0x80 | ((codepoint >> 6) & 0x3f) as u8;
        out[3] = 0x80 | (codepoint & 0x3f) as u8;
        4
    }
}

pub(crate) fn unhex4(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &b in bytes {
        value = (value << 4) | (b as char).to_digit(16)?;
    }
    Some(value)
}

/// Whether jq's number parser accepts this token.
///
/// jq builds with decNumber, whose grammar is materially wider than RFC
/// 8259 -- so this deliberately does *not* reuse
/// [`succinctly::json::validate::is_valid_number`]. All oracle-verified
/// against the pinned binary: `1.`, `.5`, `+1` and `01` are accepted,
/// while `1e`, `1e+`, `-` and `1.2.3` are not, and decNumber's special
/// forms (`nan`, `NaN5` with a payload, `snan`, `inf`, `-Infinity`) are
/// numbers too. Getting this wrong shows up as "Invalid numeric literal"
/// where jq says "Potentially truncated top-level numeric value", or vice
/// versa.
pub(crate) fn number_is_valid(token: &[u8]) -> bool {
    // The special-value words (`nan`, `sNaN12`, `-Infinity`, `+inf`) are
    // one shared definition since #2877 -- the document dispatchers and
    // the lenient validator read the same grammar from the same function.
    if succinctly::json::validate::jq_special_number(token).is_some() {
        return true;
    }
    let body = match token.first() {
        Some(b'+' | b'-') => &token[1..],
        _ => token,
    };
    if body.is_empty() {
        return false;
    }

    let (mantissa, exponent) = match body.iter().position(|&b| b == b'e' || b == b'E') {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let (integer, fraction) = match mantissa.iter().position(|&b| b == b'.') {
        Some(i) => (&mantissa[..i], Some(&mantissa[i + 1..])),
        None => (mantissa, None),
    };
    if integer.is_empty() && fraction.is_none_or(<[u8]>::is_empty) {
        return false;
    }
    if !integer.iter().all(u8::is_ascii_digit) {
        return false;
    }
    if fraction.is_some_and(|f| !f.iter().all(u8::is_ascii_digit)) {
        return false;
    }
    if let Some(exponent) = exponent {
        let digits = match exponent.first() {
            Some(b'+' | b'-') => &exponent[1..],
            _ => exponent,
        };
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests;
