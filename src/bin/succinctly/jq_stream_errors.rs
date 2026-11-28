//! Real jq's `--stream-errors` reader (#5474).
//!
//! `--stream-errors` implies `--stream` and changes one thing about it: a parse error is not
//! raised, it becomes the next input, an array `[message, path]` whose `path` is where the
//! streaming parser stood (`null` for an object key it has not read yet). The reader goes on
//! with the next line, since jq throws away only the rest of the line the error was in.
//!
//! That cannot be had from the whole-document parse `--stream` builds its events from: the
//! events a malformed document produced before the fault, and the path at the fault, are
//! properties of jq's own incremental parser. So this is a port of the streaming half of jq
//! 1.7.1's `jv_parse.c` (`stream_token`, `stream_check_done`, `scan`, `check_literal`,
//! `found_string` and the EOF branch of `jv_parser_next`), checked against the pinned
//! `/usr/bin/jq` rather than written from the documentation. It reuses
//! [`crate::cli::jq_seq_reader`]'s port of the tokenizer pieces both modes share: the `fgets` chunking,
//! the number grammar, `\uXXXX`.
//!
//! What it keeps from jq on purpose:
//!
//! - **The input is read a line at a time.** jq feeds its parser one `fgets` chunk (a line, or
//!   4095 bytes) per call and, on an error, drops what is left of the chunk
//!   (`p->curr_buf = 0`). Parser state, including the line and column counters, carries over
//!   from one chunk and one file to the next, but the dropped bytes are never counted.
//! - **A value that completes on the byte that then fails is lost.** `1}` reports
//!   `Unmatched '}' at the top-level` without the `[[],1]` event `1` had just produced, because
//!   `scan` returns the error and not the value.
//! - **There is no depth limit.** `parse_token` checks `MAX_PARSING_DEPTH`, `stream_token`
//!   does not.
//! - **A token that ends a file continues in the next one.** The parser is never reset between
//!   files.
//!
//! The scalars and strings are materialized by the checked document parser from the token's
//! bytes, so a number keeps its spelling and a string its decoding exactly as a document's would;
//! this module decides only where each one begins and ends and which error fires.

use crate::cli::jq_reader_profile::JQ_READER;
use crate::cli::jq_runner::reader_model::Fgets;
use crate::cli::jq_seq_reader::{c_string, decode_string_in_place, number_is_valid};
use succinctly::jq::{ArrayVec, OwnedValue};

/// What jq's `p->last_seen` can hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LastSeen {
    None,
    OpenArray,
    OpenObject,
    Colon,
    Comma,
    Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Normal,
    Str,
    StrEscape,
    /// jq's `JV_PARSER_WAITING_FOR_RS`: a `--seq` parser reads nothing but the bytes up to the next
    /// RS, which a `--seq` parser also starts in.
    WaitingForRs,
}

const UTF8_BOM: [u8; 3] = [0xef, 0xbb, 0xbf];
const BOM_DONE: u8 = 3;
const BOM_MALFORMED: u8 = 0xff;

/// ASCII RS, the byte that opens every record of a `--seq` stream (RFC 7464).
const RS: u8 = 0x1e;

/// What one byte did to jq's `scan`.
enum Scanned {
    /// Nothing to hand out yet: jq's `scan` returned `0`.
    More,
    /// The byte completed a value.
    Value(OwnedValue),
    /// jq's `scan` returned `OK` with no value: an RS that found nothing pending. The call that
    /// meets it returns an invalid with no message.
    Empty,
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

/// The inputs `--stream-errors` hands the program, with where jq's reader stood for each.
pub(crate) struct StreamErrorsRead {
    pub(crate) values: Vec<OwnedValue>,
    /// Parallel to `values[locations_from..]`: the index into the source list and the number of
    /// lines jq had read from that source when it yielded the value, or [`CLOSED`] for a value jq
    /// yielded after it had closed its input (`input_filename` is `null` and `input_line_number`
    /// `0` there).
    pub(crate) locations: Vec<(usize, usize)>,
    /// Where `locations` starts in `values`: 0, except for [`read_for_slurp`], which keeps only the
    /// last few.
    pub(crate) locations_from: usize,
    /// The message and location of the first parse error jq turned into an input, if there was one:
    /// the error jq raises without `--stream-errors` (#5498).
    pub(crate) first_fault: Option<(String, (usize, usize))>,
    /// How many of `values` jq's `--slurp` loop puts in its array. The loop ends at the first call
    /// that consumes the last byte of the last read, so what that call leaves pending (the close
    /// of a container) and the EOF branch's report come out after the array, as inputs of their
    /// own.
    pub(crate) inside: usize,
    /// Where jq stood when it closed the array: a source index and a line count.
    pub(crate) slurp_at: (usize, usize),
    /// The line count of the last source if an `input` that runs past the end of the stream is the
    /// call that reaches the end of the file, so that jq's input is still open to name a line: it
    /// is when no value came out of the last refill. `None` when an earlier call already
    /// reached the end and jq has closed the file (`<unknown>`).
    pub(crate) open_at_end: Option<usize>,
    /// The index in `values` of the first parse error jq turned into an input, if there was one.
    #[cfg(test)]
    pub(crate) first_error: Option<usize>,
}

/// The line count of a value yielded once jq's input is closed.
pub(crate) const CLOSED: usize = usize::MAX;

/// One refill of jq's input buffer (`jq_util_input_read_more`), with the bytes of it left in the
/// buffer [`RefillSource::next_refill`] was given.
pub(crate) struct Refill {
    source: usize,
    /// Whether the chunk holds a newline, which `read_more` counts as a line.
    newline: bool,
    /// Whether this refill is the last one, `read_more`'s return value.
    is_last: bool,
    /// Whether this refill's `fgets` hit the end of the last file: the refill jq 1.7.1 took for the
    /// last one, which `is_last` says too unless [`RefillSource::reads_to_close`] (#7810).
    hit_end: bool,
}

/// Where jq's refills come from: the sources' bytes already read ([`MemorySources`]), or files and
/// stdin read a chunk at a time ([`ChunkedSources`], #5498).
pub(crate) trait RefillSource {
    /// The next refill, its bytes left in `buf` (which is cleared first), or `None` once the empty
    /// closing refill, if there is one, has been handed out.
    fn next_refill(&mut self, buf: &mut Vec<u8>) -> Option<Refill>;

    /// The first read error that ended a source early, if one did: a source read from a file or
    /// stdin can fail part-way, where one already read cannot.
    fn take_error(&mut self) -> Option<std::io::Error> {
        None
    }

    /// Whether a byte-order mark (whole, or all the stream holds of one) was cut off the front of
    /// the sources before they reached the reader (`front_matter::stream_bom_cuts`, #7566). When
    /// none was, the sources start with the stream's own first bytes, and the reader matches them
    /// against the mark as jq's parser does (#7603).
    fn bom_cut(&self) -> bool;

    /// Whether the empty closing refill always follows the last bytes, as jq 1.8.2 reads a `--seq`
    /// stream and a slurp ([`RefillCursor::reads_to_close`], #7718, #7807).
    fn reads_to_close(&self) -> bool {
        false
    }
}

impl RefillSource for Box<dyn RefillSource> {
    fn next_refill(&mut self, buf: &mut Vec<u8>) -> Option<Refill> {
        (**self).next_refill(buf)
    }

    fn take_error(&mut self) -> Option<std::io::Error> {
        (**self).take_error()
    }

    fn bom_cut(&self) -> bool {
        (**self).bom_cut()
    }

    fn reads_to_close(&self) -> bool {
        (**self).reads_to_close()
    }
}

/// The sources' bytes as read, a leading BOM already removed.
pub(crate) struct MemorySources<S: AsRef<[(Option<usize>, Vec<u8>)]>> {
    sources: S,
    cursor: RefillCursor,
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> MemorySources<S> {
    pub(crate) fn new(sources: S) -> Self {
        let leads = STREAM_BOM_LEADS.with(|leads| leads.borrow().clone());
        Self {
            sources,
            cursor: RefillCursor {
                leads,
                ..RefillCursor::default()
            },
        }
    }
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> MemorySources<S> {
    /// The same sources read as jq 1.8.2 reads a `--seq` stream (#7718) and a slurp (#7807): the
    /// empty closing refill always follows the last bytes ([`RefillCursor::reads_to_close`]).
    fn reading_to_close(mut self) -> Self {
        self.cursor.reads_to_close = true;
        self
    }
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> RefillSource for MemorySources<S> {
    fn next_refill(&mut self, buf: &mut Vec<u8>) -> Option<Refill> {
        let refill = self.cursor.next(self.sources.as_ref())?;
        buf.clear();
        buf.extend_from_slice(refill.bytes);
        Some(Refill {
            source: refill.source,
            newline: refill.newline,
            is_last: refill.is_last,
            hit_end: refill.hit_end,
        })
    }

    fn bom_cut(&self) -> bool {
        self.cursor.leads.iter().any(|&lead| lead > 0)
    }

    fn reads_to_close(&self) -> bool {
        self.cursor.reads_to_close
    }
}

/// Opens one source when the reader reaches it.
pub(crate) type Opener = Box<dyn FnOnce() -> std::io::Result<Box<dyn std::io::BufRead>>>;

/// What the reader does once, when it asks for more past the last source (#6485): it says what jq
/// says of the files at the end of the list that would not open. At most one.
pub(crate) type Tail = Vec<Box<dyn FnOnce()>>;

/// jq's refills over files and stdin, read a chunk at a time (#5498): what is held is the source
/// being read, with its buffer, and one `fgets` chunk, 4095 bytes at most, not the input.
///
/// The refills are the ones [`MemorySources`] makes over the same bytes: a chunk runs through the
/// next newline or 4095 bytes, an empty source is a refill of its own, and the last chunk of the
/// last source is the last refill unless it filled the buffer or ended in a newline.
///
/// A source is opened when it is reached and dropped when it is read, so many files hold one
/// descriptor and one buffer. Whether a chunk that ended at a newline or at 4095 bytes was the end
/// of its source is found by the next call, which reads first, so a stream that stops after a
/// line (a pipe from a slow producer) has handed over that line without waiting for the next one.
pub(crate) struct ChunkedSources {
    openers: Vec<Option<Opener>>,
    current: Option<Box<dyn std::io::BufRead>>,
    source: usize,
    /// The chunk handed out last ended at a newline or filled the buffer, so it is not yet known
    /// whether it was the end of `current`.
    unsettled: bool,
    /// The unsettled chunk filled the buffer with no newline: if it was the end of its source,
    /// jq's next `fgets` of it returns nothing, a refill of its own (#6760).
    unsettled_full: bool,
    last: Option<(usize, bool)>,
    closed: bool,
    error: Option<std::io::Error>,
    tail: Tail,
    /// The tail's last failure is a source of its own in jq's reader, so the last source that
    /// opened does not end the stream.
    tail_is_source: bool,
    /// How many of each source's first bytes are the BOM jq's parser skips (#7569): they are read in
    /// the source's first chunk, which so holds that many fewer bytes of text, and dropped from it.
    bom_cuts: Vec<usize>,
    /// The source open in `current` has had no chunk read yet.
    at_source_front: bool,
}

impl ChunkedSources {
    /// `openers` in input order, each giving the reader of one source from its first byte; a BOM to
    /// skip is [`with_bom_cuts`](Self::with_bom_cuts)'s.
    pub(crate) fn new(openers: Vec<Opener>) -> Self {
        Self {
            openers: openers.into_iter().map(Some).collect(),
            current: None,
            source: 0,
            unsettled: false,
            unsettled_full: false,
            last: None,
            closed: false,
            error: None,
            tail: Vec::new(),
            tail_is_source: false,
            bom_cuts: Vec::new(),
            at_source_front: false,
        }
    }

    /// Skips `cuts[n]` bytes, the BOM jq's parser skips, at the front of source `n`, once its first
    /// chunk is read with them (#7569).
    pub(crate) fn with_bom_cuts(mut self, cuts: Vec<usize>) -> Self {
        self.bom_cuts = cuts;
        self
    }

    /// Has `tail` run when the reader asks past the last source (#6485).
    pub(crate) fn with_tail(mut self, tail: Tail, tail_is_source: bool) -> Self {
        self.tail = tail;
        self.tail_is_source = tail_is_source;
        self
    }

    fn fail(&mut self, error: std::io::Error) {
        self.error.get_or_insert(error);
    }
}

/// How [`read_chunk`] stopped.
#[derive(PartialEq, Eq)]
enum ChunkEnd {
    /// After a newline.
    Newline,
    /// At [`JQ_READER.read_len`](JQ_READER) bytes.
    Full,
    /// The source has no more bytes, or failed.
    Eof,
}

/// One `fgets` chunk of `reader` appended to `buf`: through the next newline, or 4095 bytes. An
/// error ends the chunk where it fell, as the end of the source does, and is handed back.
fn read_chunk(
    reader: &mut dyn std::io::BufRead,
    buf: &mut Vec<u8>,
) -> (ChunkEnd, Option<std::io::Error>) {
    while buf.len() < JQ_READER.read_len {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return (ChunkEnd::Eof, Some(e)),
        };
        if available.is_empty() {
            return (ChunkEnd::Eof, None);
        }
        let window = &available[..available.len().min(JQ_READER.read_len - buf.len())];
        match window.iter().position(|&byte| byte == b'\n') {
            Some(newline) => {
                buf.extend_from_slice(&window[..=newline]);
                reader.consume(newline + 1);
                return (ChunkEnd::Newline, None);
            }
            None => {
                buf.extend_from_slice(window);
                let taken = window.len();
                reader.consume(taken);
            }
        }
    }
    (ChunkEnd::Full, None)
}

impl RefillSource for ChunkedSources {
    fn next_refill(&mut self, buf: &mut Vec<u8>) -> Option<Refill> {
        let count = self.openers.len();
        while self.source < count {
            let source = self.source;
            let last_source = source + 1 == count && !self.tail_is_source;
            if self.current.is_none() {
                let opened = self.openers[source].take().map_or_else(
                    || {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::Other,
                            "a source opened twice",
                        ))
                    },
                    |open| open(),
                );
                self.at_source_front = true;
                self.current = Some(match opened {
                    Ok(reader) => reader,
                    Err(e) => {
                        // A source that opened when the files were checked and no longer does
                        // reads as empty, with the error kept.
                        self.fail(e);
                        Box::new(std::io::BufReader::new(std::io::empty()))
                    }
                });
            }
            let reader = self.current.as_mut().expect("a source is open");
            if self.unsettled {
                self.unsettled = false;
                // Whether the last chunk ended its source is found now, by the first read of the
                // next one.
                let mut clean_eof = false;
                let ended = match reader.fill_buf() {
                    Ok(available) => {
                        clean_eof = available.is_empty();
                        clean_eof
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => false,
                    Err(e) => {
                        self.fail(e);
                        true
                    }
                };
                let filled = core::mem::take(&mut self.unsettled_full);
                if ended {
                    self.current = None;
                    self.source += 1;
                    // Only at the end of the file: a read error is not an empty read.
                    if filled && clean_eof && !last_source {
                        // jq's `fgets` filled its buffer and has not seen the end of the file, so
                        // it reads once more, gets nothing, and a closing event the file held
                        // back comes out in this file (#6760).
                        buf.clear();
                        self.last = Some((source, false));
                        return Some(Refill {
                            source,
                            newline: false,
                            is_last: false,
                            hit_end: false,
                        });
                    }
                    continue;
                }
            }
            let reader = self.current.as_mut().expect("a source is open");
            buf.clear();
            let (end, error) = read_chunk(reader.as_mut(), buf);
            if let Some(e) = error {
                self.fail(e);
            }
            // jq's `fgets` reads the mark with the text after it, and its parser skips it.
            if std::mem::take(&mut self.at_source_front) {
                let cut = self.bom_cuts.get(source).copied().unwrap_or(0);
                buf.drain(..cut.min(buf.len()));
            }
            if buf.is_empty() {
                // A source with no bytes is a refill of its own.
                self.current = None;
                self.source += 1;
                self.last = Some((source, last_source));
                return Some(Refill {
                    source,
                    newline: false,
                    is_last: last_source,
                    hit_end: last_source,
                });
            }
            let newline = buf.ends_with(b"\n");
            let hit_eof = end == ChunkEnd::Eof && !newline;
            if end == ChunkEnd::Eof {
                self.current = None;
                self.source += 1;
            } else {
                self.unsettled = true;
                self.unsettled_full = end == ChunkEnd::Full;
            }
            let is_last = last_source && hit_eof;
            self.last = Some((source, is_last));
            return Some(Refill {
                source,
                newline,
                is_last,
                hit_end: is_last,
            });
        }
        // What a missing last file says is said on the first read past the last source. A
        // directory last is a source that has been read already (its failure counts then), and
        // what jq says of it comes on a read after this one (#6472).
        if self.tail_is_source {
            for report in self.tail.drain(..) {
                report();
            }
        }
        if !self.closed {
            self.closed = true;
            if let Some((source, false)) = self.last {
                buf.clear();
                return Some(Refill {
                    // A last file that did not open is the source this refill is read from (#6531).
                    source: if self.tail_is_source { count } else { source },
                    newline: false,
                    is_last: true,
                    hit_end: true,
                });
            }
        }
        None
    }

    fn take_error(&mut self) -> Option<std::io::Error> {
        self.error.take()
    }

    fn bom_cut(&self) -> bool {
        self.bom_cuts.iter().any(|&cut| cut > 0)
    }
}

/// Where the refills jq makes over a list of sources have got to, so that the next one can be
/// found without the whole list being built (the list is as long as the input has lines).
///
/// A file is read a line at a time (`fgets` into 4096 bytes), and the refill is the last one when
/// `fgets` hit the end of the last file: a chunk that ends in a newline, or fills the buffer, has
/// not hit it yet and is followed by a refill that returns nothing. The parser sees every byte of a
/// chunk, a NUL included (#7966).
#[derive(Default)]
struct RefillCursor {
    source: usize,
    /// Where the next chunk starts in `source`.
    pos: usize,
    /// The source and `is_last` of the refill handed out last, which decides whether the
    /// empty closing refill follows.
    last: Option<(usize, bool)>,
    closed: bool,
    /// The source whose last chunk filled the buffer with no newline, so that jq's next `fgets` of
    /// it returns nothing, a refill of its own that is not the last (#6760).
    empty_after: Option<usize>,
    /// How many bytes of each source's first chunk were a BOM, which the sources no longer hold
    /// ([`STREAM_BOM_LEADS`], #7569): that chunk has room for that many fewer of their bytes.
    leads: Vec<usize>,
    /// Whether the refill that holds the last bytes is never the last one, as in jq 1.8.2, which
    /// reports the end only once the last file is closed, one refill later (jqlang/jq#3279, #7718):
    /// the empty closing refill always follows. jq 1.7.1 took the refill that hit the end of the last
    /// file for the last one. `--seq` and every `--slurp` read this way ([`slurp_sources`], #7807);
    /// plain `--stream` without `-s` keeps 1.7.1's refills.
    reads_to_close: bool,
}

thread_local! {
    /// The BOM bytes `strip_leading_json_bom` cut off the front of each of the run's sources (#7569),
    /// which jq's `fgets` read in each one's first chunk: [`MemorySources`] over those sources reads
    /// their first chunks that much shorter. Empty when nothing was cut.
    pub(crate) static STREAM_BOM_LEADS: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A refill of the in-memory sources, with its bytes borrowed from them.
struct CursorRefill<'a> {
    source: usize,
    bytes: &'a [u8],
    newline: bool,
    is_last: bool,
    /// See [`Refill::hit_end`].
    hit_end: bool,
}

impl RefillCursor {
    fn next<'a>(&mut self, sources: &'a [(Option<usize>, Vec<u8>)]) -> Option<CursorRefill<'a>> {
        if let Some(source) = self.empty_after.take() {
            self.last = Some((source, false));
            return Some(CursorRefill {
                source,
                bytes: &[],
                newline: false,
                is_last: false,
                hit_end: false,
            });
        }
        while let Some((_, raw)) = sources.get(self.source) {
            let last_source = self.source + 1 == sources.len();
            let source = self.source;
            if raw.is_empty() {
                self.source += 1;
                let is_last = last_source && !self.reads_to_close;
                self.last = Some((source, is_last));
                return Some(CursorRefill {
                    source,
                    bytes: &[],
                    newline: false,
                    is_last,
                    hit_end: last_source,
                });
            }
            // The first chunk of a source held its BOM too.
            let lead = if self.pos == 0 {
                self.leads.get(source).copied().unwrap_or(0)
            } else {
                0
            };
            let room = JQ_READER.read_len - lead;
            let Some(read) = raw.get(self.pos..).and_then(|rest| Fgets::of(rest, room)) else {
                self.source += 1;
                self.pos = 0;
                continue;
            };
            let Fgets { len, newline } = read;
            let chunk = &raw[self.pos..self.pos + len];
            self.pos += len;
            let at_end = self.pos == raw.len();
            if at_end {
                self.source += 1;
                self.pos = 0;
            }
            let hit_eof = read.meets_end(room);
            let hit_end = last_source && at_end && hit_eof;
            let is_last = hit_end && !self.reads_to_close;
            self.last = Some((source, is_last));
            if at_end && !last_source && !newline && read.fills(room) {
                self.empty_after = Some(source);
            }
            return Some(CursorRefill {
                source,
                bytes: chunk,
                newline,
                is_last,
                hit_end,
            });
        }
        if !self.closed {
            self.closed = true;
            if let Some((source, false)) = self.last {
                return Some(CursorRefill {
                    source,
                    bytes: &[],
                    newline: false,
                    is_last: true,
                    hit_end: true,
                });
            }
        }
        None
    }
}

/// One input jq's parser yielded.
pub(crate) struct Yielded {
    pub(crate) value: OwnedValue,
    /// The source index and the lines jq had read of it ([`CLOSED`] after jq closed its input).
    pub(crate) location: (usize, usize),
    /// The message, when the input is a parse error: `[message, path]` is the input under
    /// `--stream-errors`, and the message is the error jq raises without it.
    pub(crate) error: Option<String>,
    /// Whether `error` is raised under `--stream-errors` too, not made an input: `Malformed BOM`,
    /// which `jv_parser_next` returns before it scans (#7603).
    pub(crate) raised: bool,
}

/// How jq's reader ended, known once [`Reader::next`] has returned `None`.
pub(crate) struct ReadEnd {
    /// How many of the values jq's `--slurp` loop puts in its array: see
    /// [`StreamErrorsRead::inside`].
    pub(crate) inside: usize,
    /// Where jq stood when it closed the array: see [`StreamErrorsRead::slurp_at`].
    pub(crate) slurp_at: (usize, usize),
    /// See [`StreamErrorsRead::open_at_end`].
    pub(crate) open_at_end: Option<usize>,
    /// Whether the call that read the last refill returned a parse error.
    pub(crate) terminal_fault: bool,
    /// The index among the values of the first parse error jq turned into an input, if any.
    #[cfg(test)]
    pub(crate) first_error: Option<usize>,
}

/// jq's reader over `R`, where its refills come from, handing out the inputs one at a time as the
/// refills that complete them are fed to the parser: the parser's state and the refill being
/// read are all it holds, not the values it has yielded.
pub(crate) struct Reader<R: RefillSource> {
    source: R,
    /// The bytes of the refill being fed to the parser.
    buf: Vec<u8>,
    parser: Parser,
    /// What the last byte of a refill left for the next call to hand out.
    deferred: Vec<OwnedValue>,
    inside: Option<usize>,
    slurp_at: (usize, usize),
    finished: bool,
    values_before_last_refill: usize,
    done: bool,
    /// Whether a parse error ends jq's `next_input` call, as it does where it is not an input of its
    /// own (`--seq --stream`): `-s` returns it at once and goes on in a new call that reads again.
    errors_end_call: bool,
    /// Whether the call that read the last refill returned a parse error, which costs a slurped
    /// array the position jq would otherwise name for it (#3003).
    terminal_fault: bool,
    /// The refill being fed paused after a value ([`Parser::feed_from`], #7260).
    paused: Option<PausedRefill>,
    /// Whether the call that read the last byte of the last refill with bytes returned something.
    /// Under [`RefillSource::reads_to_close`] that decides the position of what the closing refill
    /// yields, by jq 1.7.1's rule (#7607, #7718): its call after such a return closed the input
    /// before it answered, and one that was still scanning answered first.
    last_bytes_ended_call: bool,
    /// Whether a call on the last refill with bytes returned a parse error that ends its call
    /// ([`Reader::terminal_fault`]'s first half, kept for the closing refill under
    /// [`RefillSource::reads_to_close`]).
    last_bytes_errored: bool,
    /// Whether the last refill with bytes hit the end of the last file ([`Refill::hit_end`]), so
    /// that jq 1.7.1 took it for its last refill (#7810). When it did not (the last line filled its
    /// 4095-byte reads exactly, or an empty file came after it), jq 1.7.1's last refill was an
    /// empty one after it, read with the input still open, which is where 1.8.2's closing refill
    /// stands too.
    last_bytes_hit_end: bool,
}

/// Where a paused refill reads on from, and what [`Reader::step`] knew of it.
struct PausedRefill {
    at: usize,
    is_last: bool,
    drained: bool,
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> Reader<MemorySources<S>> {
    /// The reader over sources already read, a leading BOM removed.
    pub(crate) fn new(sources: S) -> Self {
        Self::from_source(MemorySources::new(sources))
    }
}

/// How a `--seq` [`Reader`] differs from a plain one.
#[derive(Clone, Copy)]
struct SeqMode {
    /// Whether a parse error is an input of its own (`--stream-errors`).
    errors_are_events: bool,
}

impl<R: RefillSource> Reader<R> {
    pub(crate) fn from_source(source: R) -> Self {
        Self::with_seq(source, None)
    }

    /// The reader over `source` for `--seq` when `seq` is given (#6115).
    fn with_seq(source: R, seq: Option<SeqMode>) -> Self {
        let mode = seq.unwrap_or(SeqMode {
            errors_are_events: true,
        });
        let seq = seq.is_some();
        let mut parser = Parser::new(seq);
        // #7603: the stream's first bytes reach a plain parser with no mark cut off them only when
        // they are no mark, or one that breaks off, which `jv_parser_set_buf` meets as jq does.
        if !seq && !source.bom_cut() {
            parser.bom = 0;
        }
        Self {
            source,
            buf: Vec::new(),
            parser,
            deferred: Vec::new(),
            inside: None,
            slurp_at: (0, 0),
            finished: false,
            values_before_last_refill: 0,
            done: false,
            errors_end_call: seq && !mode.errors_are_events,
            terminal_fault: false,
            paused: None,
            last_bytes_ended_call: false,
            last_bytes_errored: false,
            last_bytes_hit_end: false,
        }
    }

    /// The next input and the `(source index, lines read)` jq's reader stood at when it yielded
    /// it ([`CLOSED`] for the lines of one yielded after jq closed its input), or `None` once
    /// jq's reader has nothing left.
    #[cfg(test)]
    pub(crate) fn next(&mut self) -> Option<(OwnedValue, (usize, usize))> {
        self.next_yielded().map(|y| (y.value, y.location))
    }

    /// [`next`](Self::next), with whether the input is a parse error.
    pub(crate) fn next_yielded(&mut self) -> Option<Yielded> {
        loop {
            if let Some(item) = self.parser.pending.pop_front() {
                return Some(item);
            }
            if self.done {
                return None;
            }
            self.step();
        }
    }

    /// One refill of jq's input buffer, or what follows the last one; or the rest of a refill whose
    /// feed paused.
    fn step(&mut self) {
        if let Some(paused) = self.paused.take() {
            let feeding = self
                .parser
                .feed_from(&self.buf, paused.at, &mut self.deferred, true);
            self.after_feed(feeding, paused.is_last, paused.drained);
            return;
        }
        let Some(refill) = self.source.next_refill(&mut self.buf) else {
            // Whatever is left comes from calls made after jq has closed its input.
            self.parser.closed = true;
            for value in std::mem::take(&mut self.deferred) {
                self.parser.yield_value(value);
            }
            if !self.finished {
                self.parser.finish(true);
            }
            self.done = true;
            return;
        };
        let closing = refill.is_last && self.buf.is_empty() && self.source.reads_to_close();
        let parser = &mut self.parser;
        parser.strip_bom(&mut self.buf);
        if !self.buf.is_empty() {
            self.last_bytes_hit_end = refill.hit_end;
        }
        if refill.is_last {
            self.values_before_last_refill = parser.yielded;
        }
        if closing && self.last_bytes_hit_end && self.last_bytes_ended_call {
            // #7718: jq 1.8.2's closing refill is the call jq 1.7.1 made after its last refill
            // returned, which had closed the input when it answered (#7607 keeps that position).
            // That is so only when the refill with the last bytes was jq 1.7.1's last (#7810).
            parser.closed = true;
        }
        if parser.source != refill.source {
            parser.source = refill.source;
            parser.lines_read = crate::cli::jq_runner::line_seed();
        }
        if refill.newline {
            parser.lines_read += 1;
        }
        if !parser.seq && parser.bom == BOM_MALFORMED {
            // #7603: a mark that breaks off makes `jv_parser_next` return `Malformed BOM` before it
            // scans, on this call and every later one, so jq reads nothing more: its parser never
            // empties the refill. The error is raised under `--stream-errors` too, not made an
            // event, and the reader ends with it: a caller that asks again gets it again
            // ([`Yielded::raised`]).
            parser.pending.push_back(Yielded {
                value: OwnedValue::Null,
                location: (parser.source, parser.lines_read),
                error: Some(String::from("Malformed BOM")),
                raised: true,
            });
            self.finished = true;
            self.done = true;
            return;
        }
        // The call that follows a refill starts with `stream_check_done`.
        let drained = !self.deferred.is_empty();
        for value in std::mem::take(&mut self.deferred) {
            parser.yield_value(value);
        }
        // A `--seq` parser is fed the whole refill: its calls carry state across a value.
        let pause = !parser.seq;
        let feeding = parser.feed_from(&self.buf, 0, &mut self.deferred, pause);
        self.after_feed(feeding, refill.is_last, drained);
    }

    /// What [`step`](Self::step) does once a refill has been fed to its end.
    fn after_feed(&mut self, feeding: Feeding, is_last: bool, drained: bool) {
        let fed = match feeding {
            Feeding::Done(fed) => fed,
            Feeding::Paused(at) => {
                self.paused = Some(PausedRefill {
                    at,
                    is_last,
                    drained,
                });
                return;
            }
        };
        if !self.buf.is_empty() {
            self.last_bytes_ended_call = fed.ended;
            self.last_bytes_errored = self.errors_end_call && fed.errored;
        }
        let parser = &mut self.parser;
        let ended_with_value = fed.ended;
        if is_last {
            // The slurp loop ends with the first call that leaves nothing in the buffer.
            // An error returned earlier on this refill ended the call that read it, so the call that
            // reaches the end of the buffer is a later one, which reads again before it gives up.
            let first_call_empties = if self.buf.is_empty() {
                drained
            } else {
                ended_with_value && !(self.errors_end_call && fed.errored)
            };
            let errors_after_feed = parser.errors;
            if !first_call_empties {
                // After an error a call that ended on the last byte is followed by one that reads
                // again, so jq's input is closed when it answers. The EOF branch of a call that is
                // still scanning is not.
                if self.errors_end_call && fed.errored && fed.ended {
                    parser.closed = true;
                }
                // What the last byte left pending is the next call's, and comes before the EOF
                // branch.
                for value in std::mem::take(&mut self.deferred) {
                    parser.yield_value(value);
                }
                parser.finish(fed.ended || self.buf.is_empty());
                self.finished = true;
            }
            // A call that returned an error was followed by another that read again, and the read
            // after the last one closes jq's input.
            self.terminal_fault =
                if self.buf.is_empty() && self.source.reads_to_close() && self.last_bytes_hit_end {
                    // #7718: the closing refill jq 1.8.2 reads; the position the array is named
                    // at is jq 1.7.1's (#7607), whose terminal call was the last refill with bytes,
                    // and ran the EOF branch itself unless its last byte had ended a call.
                    self.last_bytes_errored
                        || (!self.last_bytes_ended_call
                            && self.errors_end_call
                            && parser.errors > errors_after_feed)
                } else {
                    self.errors_end_call && (fed.errored || parser.errors > errors_after_feed)
                };
            self.inside = Some(parser.yielded);
            self.slurp_at = (parser.source, parser.lines_read);
        }
    }

    /// The read error that ended a source early, if one did (see [`RefillSource::take_error`]).
    pub(crate) fn take_error(&mut self) -> Option<std::io::Error> {
        self.source.take_error()
    }

    /// How the read ended. Meaningful once [`next`](Self::next) has returned `None`.
    pub(crate) fn end(&self) -> ReadEnd {
        ReadEnd {
            inside: self.inside.unwrap_or(self.parser.yielded),
            slurp_at: self.slurp_at,
            open_at_end: (self.parser.yielded == self.values_before_last_refill)
                .then_some(self.parser.lines_read),
            terminal_fault: self.terminal_fault,
            #[cfg(test)]
            first_error: self.parser.first_error,
        }
    }
}

/// Whether the stream `sources` make opens with part of a UTF-8 byte-order mark and then departs
/// from it (`EF` then `1`, or `EF BB` in one source and `1` in the next), which `jv_parser_next`
/// answers with `Malformed BOM` before it scans a byte, on every call (#7603). A stream that ends
/// inside the mark is not one: it is empty input (#7454). The sources hold the stream's first bytes
/// only when no mark was cut off them ([`STREAM_BOM_LEADS`]); one that was cut is never malformed.
pub(crate) fn opens_with_malformed_bom(sources: &[(Option<usize>, Vec<u8>)]) -> bool {
    if STREAM_BOM_LEADS.with(|leads| leads.borrow().iter().any(|&lead| lead > 0)) {
        return false;
    }
    let mut matched = 0;
    for &byte in sources.iter().flat_map(|(_, raw)| raw) {
        if byte != UTF8_BOM[matched] {
            return matched > 0;
        }
        matched += 1;
        if matched == UTF8_BOM.len() {
            return false;
        }
    }
    false
}

/// Read `sources` (each source's bytes as read, a leading BOM already removed) the way
/// `jq --stream-errors` does.
pub(crate) fn read(sources: &[(Option<usize>, Vec<u8>)]) -> StreamErrorsRead {
    read_keeping(Reader::new(sources), usize::MAX, false)
}

/// The bytes [`first_event_completes_in`] tries after a file in turn: one that continues a number
/// (`0`), one that ends an array (`]`), ones that end a string (`"`, and `n"` for one cut after a
/// backslash), and ones that end the literals `true`/`false` (`e`) and `null` (`l`). A token cut
/// short at the end of a file is finished or broken differently by each, so the first event
/// differs between them.
const NEXT_FILE_PROBES: [&[u8]; 6] = [b"0", b"]", b"\"", b"n\"", b"e", b"l"];

/// The longest prefix [`first_event_completes_in`] reads: 1 MiB.
pub(crate) const FIRST_EVENT_PREFIX_LIMIT: usize = 1 << 20;

/// Whether the first thing `--stream-errors` yields from `raw` is complete inside it (#6591): the
/// next file's bytes, whatever they are, do not change it. A bare number or a half-read string at
/// the end of a file waits for the next file, so the same read followed by each of
/// [`NEXT_FILE_PROBES`] gives different first events; `[1,` gives `[[0],1]` every time. jq's main
/// loop stops one event past an open failure, so a first event that is complete in its file never
/// opens the file after it.
///
/// A prefix of `raw` is read, doubling until the answer is settled, the prefix is all of `raw`, or
/// it reaches [`FIRST_EVENT_PREFIX_LIMIT`] (the answer is then `false`: a first event that long is
/// not worth reading the file for, and `false` reports every file, as before): the prefix's end
/// stands in for the file's end, so equal events at some prefix mean the event was complete before
/// it. The probes are no proof for every cut token (a literal cut after two letters is broken by
/// all of them alike), so this is the answer for a file that starts a token of its own, which is
/// what the caller establishes first ([`text_ends_between_tokens`] in `jq_runner`).
pub(crate) fn first_event_completes_in(raw: &[u8]) -> bool {
    let first = |prefix: &[u8], next: &[u8]| {
        let sources = [(None, prefix.to_vec()), (None, next.to_vec())];
        Reader::new(&sources[..])
            .next_yielded()
            .map(|got| (got.value, got.error))
    };
    let mut end = raw.len().min(4096);
    loop {
        let prefix = &raw[..end];
        let settled = first(prefix, NEXT_FILE_PROBES[0]);
        if NEXT_FILE_PROBES[1..]
            .iter()
            .all(|probe| first(prefix, probe) == settled)
        {
            return true;
        }
        if end == raw.len() || end >= FIRST_EVENT_PREFIX_LIMIT {
            return false;
        }
        end = (end * 2).min(raw.len());
    }
}

/// How many trailing locations [`read_for_slurp`] keeps: the values jq's `--slurp` loop leaves
/// after its array are the close it still held and the EOF report.
const SLURP_TAIL: usize = 8;

/// [`read`] for `--slurp`, which puts every value in one array and so needs the location of only the
/// values after it (when `locations_from` is past `inside`, they were not all kept: see
/// [`StreamErrorsRead::locations_from`] and read again with [`read`]) and of the first parse error
/// (#5498). A location is 16 bytes a value, and a stream of events has one per event.
///
/// With `stop_at_fault` the read ends at the first parse error, whose message is
/// [`StreamErrorsRead::first_fault`]: `--slurp` without `--stream-errors` raises it and prints
/// nothing else, so what follows is never read.
///
/// The read is jq 1.8.2's ([`slurp_sources`]): `failed_tail` is its exception.
pub(crate) fn read_for_slurp(
    sources: &[(Option<usize>, Vec<u8>)],
    stop_at_fault: bool,
    failed_tail: bool,
) -> StreamErrorsRead {
    read_keeping(
        Reader::from_source(slurp_sources(sources, failed_tail)),
        SLURP_TAIL,
        stop_at_fault,
    )
}

/// [`read_for_slurp`], keeping every location: for the read a slurp with more values after its
/// array than [`SLURP_TAIL`] takes again.
pub(crate) fn read_whole_slurp(
    sources: &[(Option<usize>, Vec<u8>)],
    failed_tail: bool,
) -> StreamErrorsRead {
    read_keeping(
        Reader::from_source(slurp_sources(sources, failed_tail)),
        usize::MAX,
        false,
    )
}

/// The refills a `--slurp` read takes from `sources`: jq 1.8.2's, which always end in the empty
/// closing refill (#7807).
///
/// jq 1.7.1's slurp loop closed its array at the call that emptied the refill that hit the end of
/// the last file, so what that call's parser still held came out after the array, from a call of its
/// own: the closing event of a container that ends the text (#7523), and the fault of a text that
/// ends in one when the last byte completed a value (`2"`, `1[`, and `[1,` under `--stream`), which
/// printed the array and then the error.
/// jq 1.8.2 reads the empty closing refill before it closes the array (jqlang/jq#3279, commit
/// 4e3088f, "Fix `--slurp --stream` when input has no trailing newline character"), so that call is
/// the array's last: a value it yields is in the array, and a fault it meets is met before the array
/// closes, which `-s` then never prints (`-n -s` raises it from the first `input`, before the array).
/// `succinctly jq` follows 1.8.2 on every route that slurps: this reader for `--stream -s`,
/// `--stream-errors -s` and `--seq` (#7718), and the documents' route, which prints no array once it
/// meets a fault (`slurp_documents` and the slurp branch of `read_inputs` in `jq_runner`).
///
/// The exception is `failed_tail`, a list that ends in a file that did not open or in a directory:
/// the failed read is the last refill in both releases, and what jq 1.8.2 reads past a last
/// directory is #7607's, which keeps jq 1.7.1's answers.
fn slurp_sources(
    sources: &[(Option<usize>, Vec<u8>)],
    failed_tail: bool,
) -> MemorySources<&[(Option<usize>, Vec<u8>)]> {
    // #7523, #7807: the slurp reads to close, as jq 1.8.2's does. There is no code for jq 1.7.1's
    // slurp loop, so the profile may not ask for it.
    const _: () = assert!(JQ_READER.stream_slurp_reads_to_close);
    let memory = MemorySources::new(sources);
    if failed_tail {
        memory
    } else {
        memory.reading_to_close()
    }
}

/// What `reader` yields, as [`read`] reports it, keeping the location of the last `keep` values
/// only, and stopping at the first parse error if asked to.
fn read_keeping<R: RefillSource>(
    mut reader: Reader<R>,
    keep: usize,
    stop_at_fault: bool,
) -> StreamErrorsRead {
    let mut values = Vec::new();
    let mut locations = std::collections::VecDeque::new();
    let mut first_fault = None;
    while let Some(yielded) = reader.next_yielded() {
        if yielded.raised {
            // #7603: an error that is not an input, which ends the read (`jq_runner` meets it
            // before it reads: `opens_with_malformed_bom`).
            first_fault = yielded.error.map(|message| (message, yielded.location));
            break;
        }
        if let (Some(message), None) = (yielded.error, &first_fault) {
            first_fault = Some((message, yielded.location));
            if stop_at_fault {
                values.push(yielded.value);
                break;
            }
        }
        values.push(yielded.value);
        if locations.len() == keep {
            locations.pop_front();
        }
        locations.push_back(yielded.location);
    }
    let end = reader.end();
    StreamErrorsRead {
        inside: end.inside,
        slurp_at: end.slurp_at,
        open_at_end: end.open_at_end,
        #[cfg(test)]
        first_error: end.first_error,
        locations_from: values.len() - locations.len(),
        first_fault,
        values,
        locations: locations.into(),
    }
}

/// A parse error `--seq --stream` warned about, with where the program stood when it did.
pub(crate) struct SeqFault {
    /// How many of [`SeqRead::values`] jq had handed out before it: `0` for a fault `-s` met before
    /// it closed its array.
    pub(crate) before: usize,
    pub(crate) message: String,
    /// The source index and the lines jq had read of it.
    pub(crate) location: (usize, usize),
    /// Whether `-s` met it after closing its array, so that it comes out after the program ran on
    /// the array.
    pub(crate) after_array: bool,
}

/// The inputs `--seq` hands the program once it reads with jq's streaming parser (#6115).
pub(crate) struct SeqRead {
    /// The events, or under `-s` the array of them and then the events that came after it.
    pub(crate) values: Vec<OwnedValue>,
    /// Parallel to `values`, as in [`StreamErrorsRead::locations`].
    pub(crate) locations: Vec<(usize, usize)>,
    /// The parse errors jq warned about, in order. Empty under `--stream-errors`, where each is one
    /// of `values` instead.
    pub(crate) faults: Vec<SeqFault>,
    /// See [`StreamErrorsRead::open_at_end`].
    pub(crate) open_at_end: Option<usize>,
}

/// Read `sources` (each source's bytes as read, a leading BOM already removed) the way
/// `jq --seq --stream` does, or `--seq --stream-errors` when `errors_are_events` (#6115).
///
/// Read to the close, as jq 1.8.2 reads (#7718: an empty refill follows the last bytes), unless the
/// list ends in a file that failed (`failed_tail`): a file after the last that opened, whose empty
/// read is the last refill in both releases, or a directory, whose read jq 1.8.2 follows with one
/// more that #7607 leaves to jq 1.7.1.
///
/// A record's events come out as the bytes that complete them are read, so a record cut short
/// still yields the events before the cut, and the cut is a warning: `jq: ignoring parse error`.
pub(crate) fn read_seq(
    sources: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
    errors_are_events: bool,
    failed_tail: bool,
) -> SeqRead {
    let mut reader = Reader::with_seq(
        slurp_sources(sources, failed_tail),
        Some(SeqMode { errors_are_events }),
    );
    // Each event and each fault with its place in the sequence of inputs jq yielded.
    let mut events: Vec<(usize, OwnedValue, (usize, usize))> = Vec::new();
    let mut faults: Vec<(usize, usize, String, (usize, usize))> = Vec::new();
    let mut index = 0;
    while let Some(item) = reader.next_yielded() {
        match item.error {
            Some(message) if !errors_are_events => {
                faults.push((index, events.len(), message, item.location));
            }
            _ => events.push((index, item.value, item.location)),
        }
        index += 1;
    }
    let end = reader.end();
    if !slurp {
        return SeqRead {
            faults: faults
                .into_iter()
                .map(|(_, before, message, location)| SeqFault {
                    before,
                    message,
                    location,
                    after_array: false,
                })
                .collect(),
            locations: events.iter().map(|(_, _, at)| *at).collect(),
            values: events.into_iter().map(|(_, value, _)| value).collect(),
            open_at_end: end.open_at_end,
        };
    }
    // `-s` closes its array at the call that empties jq's buffer: what comes after is an input of
    // its own.
    let inside = events.partition_point(|(at, _, _)| *at < end.inside);
    let after = events.split_off(inside);
    let array = OwnedValue::array_from(events.into_iter().map(|(_, value, _)| value).collect());
    let mut values = vec![array];
    // A fault in the call that read the last refill leaves jq's input closed when it dispatches the
    // array, so `input_filename` is `null` there (`--stream-errors` has no such fault: the error is
    // an input).
    let array_at = if end.terminal_fault && !errors_are_events {
        (end.slurp_at.0, CLOSED)
    } else {
        end.slurp_at
    };
    let mut locations = vec![array_at];
    let after_indexes: Vec<usize> = after.iter().map(|(at, _, _)| *at).collect();
    for (_, value, at) in after {
        values.push(value);
        locations.push(at);
    }
    SeqRead {
        values,
        locations,
        faults: faults
            .into_iter()
            .map(|(at, _, message, location)| {
                let after_array = at >= end.inside;
                SeqFault {
                    before: if after_array {
                        1 + after_indexes.partition_point(|&event| event < at)
                    } else {
                        0
                    },
                    message,
                    location,
                    after_array,
                }
            })
            .collect(),
        open_at_end: end.open_at_end,
    }
}

/// What `-n -s --stream` hands the program, in the order jq's `input` returns it (#6005).
///
/// Under `-n` jq reads on the first `input`, and a fault ends the call that meets it: the next call
/// goes on with the rest of the stream. So every fault the slurp loop meets before it closes its
/// array comes out first, one per call, then the array, and what the loop left for the calls after
/// it (the close it still held, a fault at the end of the stream) comes out in order after it.
pub(crate) struct DeferredSlurp {
    /// The events the array holds.
    pub(crate) array: Vec<OwnedValue>,
    /// Where jq stood when it closed the array: a source index and a line count.
    pub(crate) slurp_at: (usize, usize),
    /// The faults raised before the array, in order, each with where jq stood.
    pub(crate) before: Vec<(String, (usize, usize))>,
    /// The inputs after the array, in order.
    pub(crate) after: Vec<Afterwards>,
}

/// One input of [`DeferredSlurp::after`].
pub(crate) enum Afterwards {
    Value(OwnedValue, (usize, usize)),
    Fault(String, (usize, usize)),
}

/// [`read_for_slurp`] for `-n -s --stream`: the whole stream, with every fault set apart from the
/// events instead of stopping the read at the first one.
///
/// Memory is the events and one entry per fault, as [`read_for_slurp`]'s is: the location of only
/// the last [`SLURP_TAIL`] events is kept, since the inputs after the array are among them.
///
/// The read is jq 1.8.2's ([`slurp_sources`]): `failed_tail` is its exception.
pub(crate) fn read_for_deferred_slurp(
    sources: &[(Option<usize>, Vec<u8>)],
    failed_tail: bool,
) -> DeferredSlurp {
    let mut reader = Reader::from_source(slurp_sources(sources, failed_tail));
    // Every event, and the faults with where they came in the sequence of inputs jq yielded.
    let mut events = Vec::new();
    let mut faults: Vec<(usize, String, (usize, usize))> = Vec::new();
    // The index and location of the last few events, which may come after the array.
    let mut tail = std::collections::VecDeque::new();
    let mut index = 0;
    while let Some(item) = reader.next_yielded() {
        match item.error {
            Some(message) => faults.push((index, message, item.location)),
            None => {
                events.push(item.value);
                if tail.len() == SLURP_TAIL {
                    tail.pop_front();
                }
                tail.push_back((index, item.location));
            }
        }
        index += 1;
    }
    let end = reader.end();
    // The events past `inside` are left for the calls after the array: the last few.
    let outside = tail.iter().filter(|(at, _)| *at >= end.inside).count();
    let after_events = events.split_off(events.len() - outside);
    let mut after: Vec<(usize, Afterwards)> = tail
        .iter()
        .skip(tail.len() - outside)
        .zip(after_events)
        .map(|(&(at, location), value)| (at, Afterwards::Value(value, location)))
        .collect();
    let mut before = Vec::new();
    for (at, message, location) in faults {
        if at < end.inside {
            before.push((message, location));
        } else {
            after.push((at, Afterwards::Fault(message, location)));
        }
    }
    after.sort_by_key(|(at, _)| *at);
    DeferredSlurp {
        array: events,
        slurp_at: end.slurp_at,
        before,
        after: after.into_iter().map(|(_, item)| item).collect(),
    }
}

/// What [`Parser::feed_from`] did with a refill.
struct Fed {
    /// Whether the last byte ended a call, which is whether the call that read the refill's last
    /// byte returned something (a value, an error, or the nothing an RS leaves).
    ended: bool,
    /// Whether any call on the refill returned an error.
    errored: bool,
}

/// How many events a pausing feed yields before it hands them out (#7260): few enough that what they
/// hold is still in the first-level data cache when the program reads them, enough that the parser's
/// code is not evicted by the program's between every two.
const PAUSE_EVENTS: usize = 32;

/// A byte `scan` treats inside a string only by adding it to the token: not a quote, a backslash,
/// a line feed (which counts a line) or an RS (which ends a `--seq` record).
#[inline]
fn is_plain_string_byte(b: u8) -> bool {
    !matches!(b, b'"' | b'\\' | b'\n' | RS)
}

/// How far [`Parser::feed_from`] got: to the end of its refill, or to a pause after a value.
enum Feeding {
    Done(Fed),
    /// The byte to read on from.
    Paused(usize),
}

impl Fed {
    fn ended() -> Self {
        Self {
            ended: true,
            errored: false,
        }
    }
}

/// A parse error as `--stream-errors` hands it over (`[message, path]`) and the message alone.
struct ParseFault {
    value: OwnedValue,
    message: String,
}

/// The depth from which the events of a path share it ([`Parser::path_value`], #7567). Below it a
/// path is copied per event, as before: the copy is short, and the records of an ordinary stream
/// (a few levels deep) pay nothing for the share.
const SHARE_PATH_FROM: usize = 64;

struct Parser {
    /// Whether this is a `--seq` parser (`JV_PARSE_SEQ`): records are opened by an RS byte, and a
    /// fault abandons the record instead of the rest of the refill (#6115).
    seq: bool,
    /// jq's `bom_strip_position`: how much of a leading byte-order mark `jv_parser_set_buf` has
    /// matched, `3` once it is past the mark (or found none), and `0xff` for a mark that started
    /// and then broke off. Only a `--seq` parser keeps the mark (the other modes have it removed
    /// before they read), and a broken one wipes its state at the start of every call.
    bom: u8,
    line: usize,
    column: usize,
    st: St,
    /// jq's `p->path`; its length is jq's `p->stacklen`. An element is a number (inside an array),
    /// a string (inside an object, once its key is known) or `null` (inside an object, key not yet
    /// read).
    path: Vec<OwnedValue>,
    /// The path as an array value its events share, kept once the path is [`SHARE_PATH_FROM`]
    /// deep (#7567), as jq's events share `p->path`: each event of a deep path takes a window on
    /// it ([`Parser::path_value`]), so the closes of a document nested `n` deep cost `O(n)` in
    /// all, where a copy of the path per event cost `O(n^2)`. A shallower path is copied per event
    /// as before, which is cheaper than sharing it: a write to a shared path would copy it anyway.
    shared_path: Option<ArrayVec>,
    /// How many leading elements of `shared_path` are known to be `path`'s, the last one aside:
    /// set when the share is built and lowered by a pop, and never by a push or a write, which keeps
    /// the parser's ordinary steps as they were ([`Parser::path_value`] says why that is enough).
    shared_valid: usize,
    last_seen: LastSeen,
    /// jq's `p->output`: zero to three elements. `[path]` closes a container, `[path, value]` is a
    /// leaf, and `[path, value, true]` is a leaf whose container closes right after it, which
    /// [`Parser::check_done`] hands out as the leaf and then `[path]`.
    output: Vec<OwnedValue>,
    next: Option<OwnedValue>,
    /// jq's `tokenbuf`/`tokenpos`, as in [`crate::cli::jq_seq_reader`]: a buffer that is not cleared
    /// with the token. jq 1.7.1's `check_literal` read `tokenbuf[1]` for a bare `n` without checking
    /// `tokenpos`; jq 1.8.2 does not, and neither does [`Parser::check_literal`] since #7525.
    token_buf: Vec<u8>,
    token_len: usize,
    source: usize,
    lines_read: usize,
    /// Set once jq has closed its input, for the calls made after the last refill.
    closed: bool,
    /// What has been yielded and not yet handed to the caller, with the `(source, lines read)`
    /// jq stood at.
    pending: std::collections::VecDeque<Yielded>,
    /// How many values the parser has yielded in all, handed out or not.
    yielded: usize,
    /// How many of them are parse errors.
    errors: usize,
    #[cfg(test)]
    first_error: Option<usize>,
}

impl Parser {
    fn new(seq: bool) -> Self {
        Self {
            seq,
            bom: if seq { 0 } else { BOM_DONE },
            line: 1,
            column: 0,
            st: if seq { St::WaitingForRs } else { St::Normal },
            path: Vec::new(),
            shared_path: None,
            shared_valid: 0,
            last_seen: LastSeen::None,
            output: Vec::new(),
            next: None,
            token_buf: Vec::new(),
            token_len: 0,
            source: 0,
            lines_read: crate::cli::jq_runner::line_seed(),
            closed: false,
            pending: std::collections::VecDeque::new(),
            yielded: 0,
            errors: 0,
            #[cfg(test)]
            first_error: None,
        }
    }

    /// The leading-mark loop of jq's `jv_parser_set_buf`, over a refill: the bytes that match the
    /// mark are removed from it and never counted as columns.
    fn strip_bom(&mut self, buf: &mut Vec<u8>) {
        let mut skip = 0;
        while skip < buf.len() && self.bom < BOM_DONE {
            if buf[skip] == UTF8_BOM[usize::from(self.bom)] {
                skip += 1;
                self.bom += 1;
            } else if self.bom == 0 {
                // No mark in this document.
                self.bom = BOM_DONE;
            } else {
                // A mark that started and broke off.
                self.bom = BOM_MALFORMED;
            }
        }
        buf.drain(..skip);
    }

    /// jq's `parser_reset` for a streaming parser.
    fn reset(&mut self) {
        self.path.clear();
        self.shared_path = None;
        self.last_seen = LastSeen::None;
        self.output.clear();
        self.next = None;
        self.token_len = 0;
        self.st = St::Normal;
    }

    fn yield_value(&mut self, value: OwnedValue) {
        self.push(value, None);
    }

    fn push(&mut self, value: OwnedValue, error: Option<String>) {
        let line = if self.closed { CLOSED } else { self.lines_read };
        self.pending.push_back(Yielded {
            value,
            location: (self.source, line),
            error,
            raised: false,
        });
        self.yielded += 1;
    }

    /// [`Parser::yield_value`] for a parse error, remembering where the first one fell.
    fn yield_error(&mut self, fault: ParseFault) {
        #[cfg(test)]
        self.first_error.get_or_insert(self.yielded);
        self.errors += 1;
        self.push(fault.value, Some(fault.message));
    }

    /// The path as it stands, as an array value. Built in its array block directly (#7260):
    /// cloned into a `Vec` first, every event's path was a second allocation and a copy. From
    /// [`SHARE_PATH_FROM`] deep it is a window on the shared path instead (#7567), as jq's
    /// `jv_array_slice(p->path, ...)` is, when the share still holds the path.
    ///
    /// The parser writes only the path's last element, and a pop lowers `shared_valid` below the
    /// new last element. So with the path no longer than the share and `shared_valid` reaching its
    /// last element, every element before the last is the share's, and the last is compared: a
    /// push past the share, a pop and then a push, or a write since the share was built all fail one
    /// of the three. A run of closes passes them, one window each, which is what makes the closes of
    /// a deep document linear.
    #[inline(always)]
    fn path_value(&mut self) -> OwnedValue {
        if self.path.len() < SHARE_PATH_FROM {
            return OwnedValue::Array(ArrayVec::from_slice(&self.path));
        }
        self.shared_path_value()
    }

    /// [`Parser::path_value`] from [`SHARE_PATH_FROM`] deep: out of line, so the shallow paths of
    /// an ordinary stream inline only the copy they always made.
    #[inline(never)]
    fn shared_path_value(&mut self) -> OwnedValue {
        let len = self.path.len();
        if let Some(shared) = &self.shared_path {
            if len <= shared.len()
                && self.shared_valid + 1 >= len
                && shared[len - 1] == self.path[len - 1]
            {
                return OwnedValue::Array(shared.slice(0..len));
            }
        }
        let shared = ArrayVec::from_slice(&self.path);
        self.shared_valid = len;
        let value = OwnedValue::Array(shared.clone());
        self.shared_path = Some(shared);
        value
    }

    /// Drops the path's last element. The share then vouches for the elements before the new last
    /// one only ([`Parser::path_value`]), and is dropped once the path is shallower than it is kept
    /// for.
    #[inline(always)]
    fn pop_path(&mut self) {
        self.path.pop();
        // The share exists only from `SHARE_PATH_FROM` deep, so a shallower pop asks the length
        // it already has, and not the share.
        if self.path.len() + 1 >= SHARE_PATH_FROM {
            self.pop_shared_path();
        }
    }

    /// [`Parser::pop_path`]'s work on the share, out of line for the same reason as
    /// [`Parser::shared_path_value`].
    #[inline(never)]
    fn pop_shared_path(&mut self) {
        if self.path.len() < SHARE_PATH_FROM {
            self.shared_path = None;
        } else if self.shared_path.is_some() {
            self.shared_valid = self.shared_valid.min(self.path.len() - 1);
        }
    }

    /// jq's `make_error` with `JV_PARSE_STREAM_ERRORS`: the message and the path as it stands.
    fn error_value(&mut self, message: String) -> ParseFault {
        ParseFault {
            value: OwnedValue::array_from(vec![
                OwnedValue::String(message.clone().into()),
                self.path_value(),
            ]),
            message,
        }
    }

    /// One refill's bytes, which are one call to `jv_parser_next` or more: the values it completes
    /// are yielded as they are found, and an error ends the refill. What the refill's last byte
    /// leaves pending goes to `deferred`, since the call that hands it out comes after the next
    /// refill. Whether the last call yielded a value, which an error does wherever it fell, is
    /// the result.
    ///
    /// A `--seq` parser differs in two ways. An error ends its call only, since `jv_parser_next`
    /// keeps the buffer when it reads a record sequence, and the call that meets an RS with
    /// nothing pending returns an invalid with no message, which jq 1.8.2 reads past wherever it
    /// falls (#7718): jq 1.7.1 ended its input there when it was the first call after the refill
    /// that hit the end of the file (#2998).
    ///
    /// Fed from byte `from` of the refill, and when `pause` is set, stopping after
    /// a byte that leaves [`PAUSE_EVENTS`] values waiting, unless it is the refill's last (#7260):
    /// the reader hands those out before the parser reads on, so a refill's worth of values is not
    /// built ahead of the program reading them. Only a parser that is not `--seq`'s pauses: its
    /// calls carry no state across a value but the byte reached.
    fn feed_from(
        &mut self,
        chunk: &[u8],
        from: usize,
        deferred: &mut Vec<OwnedValue>,
        pause: bool,
    ) -> Feeding {
        debug_assert!(!(pause && self.seq), "a --seq parser does not pause");
        let mut errored = false;
        let mut call_start = true;
        // Where a run of string bytes read in one step ends (#7260).
        let mut run_end = from;
        for (index, &ch) in chunk.iter().enumerate().skip(from) {
            if index < run_end {
                continue;
            }
            let last = index + 1 == chunk.len();
            if call_start && self.bom == BOM_MALFORMED {
                // `jv_parser_next` begins by wiping the state of a parser whose mark broke off,
                // which includes anything the last call left pending.
                self.reset();
            }
            call_start = false;
            if self.st == St::WaitingForRs {
                // `jv_parser_next` skips to the next RS without scanning, but counts the position.
                if ch == b'\n' {
                    self.line += 1;
                    self.column = 0;
                } else {
                    self.column += 1;
                }
                if ch == RS {
                    self.st = St::Normal;
                }
                continue;
            }
            if self.st == St::Str && is_plain_string_byte(ch) {
                // #7260: what `scan` does to each byte of a run inside a string that holds no
                // quote, backslash, line feed or RS (the bytes it treats apart): a column each,
                // added to the token, the state left `Str`.
                run_end = chunk[index..]
                    .iter()
                    .position(|&b| !is_plain_string_byte(b))
                    .map_or(chunk.len(), |n| index + n);
                self.column += run_end - index;
                self.token_extend(&chunk[index..run_end]);
                continue;
            }
            match self.scan(ch) {
                Ok(Scanned::Value(value)) => {
                    call_start = true;
                    self.yield_value(value);
                    // The next call starts with `stream_check_done`, which hands out whatever the
                    // byte left pending (the close of a container) before it scans another, unless
                    // a broken mark wiped it first.
                    while self.bom != BOM_MALFORMED {
                        let Some(value) = self.check_done() else {
                            break;
                        };
                        if last {
                            deferred.push(value);
                        } else {
                            self.yield_value(value);
                        }
                    }
                    if last {
                        return Feeding::Done(Fed {
                            errored,
                            ..Fed::ended()
                        });
                    }
                    if pause && self.pending.len() >= PAUSE_EVENTS {
                        return Feeding::Paused(index + 1);
                    }
                }
                Ok(Scanned::More) => {}
                Ok(Scanned::Empty) => {
                    call_start = true;
                    if last {
                        return Feeding::Done(Fed {
                            errored,
                            ..Fed::ended()
                        });
                    }
                }
                Err(message) => {
                    // Not for an RS: the byte that ends a record is not skipped, and the parser
                    // starts the next one from it.
                    let resync = if self.seq && ch != RS {
                        " (need RS to resync)"
                    } else {
                        ""
                    };
                    let error = self.error_value(format!(
                        "{message} at line {}, column {}{resync}",
                        self.line, self.column
                    ));
                    self.reset();
                    self.yield_error(error);
                    errored = true;
                    call_start = true;
                    if !self.seq {
                        // `p->curr_buf = 0`: the rest of this refill is thrown away.
                        return Feeding::Done(Fed {
                            errored,
                            ..Fed::ended()
                        });
                    }
                    if last {
                        return Feeding::Done(Fed {
                            errored,
                            ..Fed::ended()
                        });
                    }
                }
            }
        }
        Feeding::Done(Fed {
            ended: false,
            errored,
        })
    }

    /// The EOF branch of `jv_parser_next`.
    ///
    /// `new_call` is whether a call ended on the last byte, so that this one begins with the wipe a
    /// broken mark costs; the EOF branch of the call still scanning the last bytes does not.
    fn finish(&mut self, new_call: bool) {
        if new_call && self.bom == BOM_MALFORMED {
            self.reset();
        }
        let (line, column) = (self.line, self.column);
        if self.st == St::WaitingForRs {
            let error = self.error_value(format!(
                "Unfinished abandoned text at EOF at line {line}, column {column}"
            ));
            self.yield_error(error);
            return;
        }
        if self.st != St::Normal {
            let error = self.error_value(format!(
                "Unfinished string at EOF at line {line}, column {column}"
            ));
            self.yield_error(error);
            return;
        }
        if let Err(message) = self.check_literal() {
            let error =
                self.error_value(format!("{message} at EOF at line {line}, column {column}"));
            self.yield_error(error);
            return;
        }
        if !self.path.is_empty() {
            let error = self.error_value(format!(
                "Unfinished JSON term at EOF at line {line}, column {column}"
            ));
            self.yield_error(error);
            return;
        }
        if let Some(value) = self.next.take() {
            let event = OwnedValue::Array(ArrayVec::from_array([self.path_value(), value]));
            self.yield_value(event);
        }
    }

    /// jq's `scan`.
    fn scan(&mut self, ch: u8) -> Result<Scanned, &'static str> {
        self.column += 1;
        if ch == b'\n' {
            self.line += 1;
            self.column = 0;
        }
        if self.seq && ch == RS {
            if self.check_truncation() {
                // jq words it `Potentially truncated top-level numeric value` when the open record
                // is a top-level number, which a streaming parser never has: `check_done` hands a
                // value at depth 0 out in the scan that completes it, so none is pending here.
                return Err("Truncated value");
            }
            self.check_literal()?;
            if self.st == St::Normal {
                if let Some(value) = self.check_done() {
                    return Ok(Scanned::Value(value));
                }
            }
            self.reset();
            return Ok(Scanned::Empty);
        }
        // A value found before the byte fails is dropped with the failure: jq returns the error
        // and not `*out`.
        let mut answer = None;
        if self.st == St::Normal {
            let cls = classify(ch);
            if cls != Cls::Literal {
                self.check_literal()?;
                if let Some(value) = self.check_done() {
                    answer = Some(value);
                }
            }
            match cls {
                Cls::Literal => self.token_add(ch),
                // A value the token before it completed is dropped with the fault.
                Cls::Invalid => return Err(succinctly::jq::INVALID_CHARACTER),
                Cls::Whitespace => {}
                Cls::Quote => self.st = St::Str,
                Cls::Structure => self.stream_token(ch)?,
            }
            if let Some(value) = self.check_done() {
                answer = Some(value);
            }
        } else if ch == b'"' && self.st == St::Str {
            self.found_string()?;
            self.st = St::Normal;
            if let Some(value) = self.check_done() {
                answer = Some(value);
            }
        } else {
            self.token_add(ch);
            self.st = if ch == b'\\' && self.st == St::Str {
                St::StrEscape
            } else {
                St::Str
            };
        }
        Ok(answer.map_or(Scanned::More, Scanned::Value))
    }

    /// jq's `stream_seq_check_truncation`: an RS arrived while a record was still open. jq also
    /// tests the pending scalar, but one is never pending at depth 0 (see [`Parser::scan`]), and at
    /// any other depth the path has already answered.
    fn check_truncation(&self) -> bool {
        !self.path.is_empty()
    }

    /// [`token_add`](Self::token_add) of each of `bytes`, the buffer grown as it would grow
    /// byte by byte.
    fn token_extend(&mut self, bytes: &[u8]) {
        while self.token_len + bytes.len() > self.token_buf.len() {
            self.token_buf.resize(self.token_buf.len() * 2 + 256, 0);
        }
        self.token_buf[self.token_len..self.token_len + bytes.len()].copy_from_slice(bytes);
        self.token_len += bytes.len();
    }

    /// jq's `tokenadd`, growth policy included.
    fn token_add(&mut self, ch: u8) {
        if self.token_len == self.token_buf.len() {
            self.token_buf.resize(self.token_buf.len() * 2 + 256, 0);
        }
        self.token_buf[self.token_len] = ch;
        self.token_len += 1;
    }

    /// jq's `stream_check_done`: the next value to hand out, if any. A top-level scalar goes out as
    /// `[[], scalar]`; otherwise the pending `output`, a leaf-and-close pair as the leaf first.
    fn check_done(&mut self) -> Option<OwnedValue> {
        if self.path.is_empty() {
            if let Some(value) = self.next.take() {
                return Some(OwnedValue::Array(ArrayVec::from_array([
                    self.path_value(),
                    value,
                ])));
            }
        }
        if self.output.is_empty() {
            return None;
        }
        if self.output.len() > 2 {
            // `[path, value, true]`: the leaf takes the value, and `[path]` is left to close.
            self.output.truncate(2);
            let value = self.output.pop().unwrap_or(OwnedValue::Null);
            let leaf = ArrayVec::from_array([self.output[0].clone(), value]);
            return Some(OwnedValue::Array(leaf));
        }
        Some(event_array(std::mem::take(&mut self.output)))
    }

    /// jq's `value`, for a streaming parser.
    fn value(&mut self, value: OwnedValue) -> Result<(), &'static str> {
        if self.next.is_some() || self.last_seen == LastSeen::Value {
            return Err("Expected separator between values");
        }
        self.last_seen = if self.path.is_empty() {
            LastSeen::None
        } else {
            LastSeen::Value
        };
        self.next = Some(value);
        Ok(())
    }

    fn last_is_number(&self) -> bool {
        matches!(
            self.path.last(),
            Some(OwnedValue::Int(_) | OwnedValue::Float(_))
        )
    }

    fn last_is_string(&self) -> bool {
        matches!(self.path.last(), Some(OwnedValue::String(_)))
    }

    /// jq's `stream_token`.
    fn stream_token(&mut self, ch: u8) -> Result<(), &'static str> {
        match ch {
            b'[' => {
                if self.next.is_some() {
                    return Err("Expected a separator between values");
                }
                if self.last_seen == LastSeen::OpenObject {
                    return Err("Expected string key after '{', not '['");
                }
                if self.last_seen == LastSeen::Comma && !self.last_is_number() {
                    return Err("Expected string key after ',' in object, not '['");
                }
                self.path.push(OwnedValue::Int(0));
                self.last_seen = LastSeen::OpenArray;
            }
            b'{' => {
                if self.last_seen == LastSeen::Value {
                    return Err("Expected a separator between values");
                }
                if self.last_seen == LastSeen::OpenObject {
                    return Err("Expected string key after '{', not '{'");
                }
                if self.last_seen == LastSeen::Comma && !self.last_is_number() {
                    return Err("Expected string key after ',' in object, not '{'");
                }
                self.path.push(OwnedValue::Null);
                self.last_seen = LastSeen::OpenObject;
            }
            b':' => {
                if self.path.is_empty() || self.last_is_number() {
                    return Err("':' not as part of an object");
                }
                if self.next.is_none() || self.last_seen == LastSeen::None {
                    return Err("Expected string key before ':'");
                }
                if !matches!(self.next, Some(OwnedValue::String(_))) {
                    return Err("Object keys must be strings");
                }
                if self.last_seen != LastSeen::Value {
                    return Err("':' should follow a key");
                }
                self.last_seen = LastSeen::Colon;
                if let (Some(mut key), Some(slot)) = (self.next.take(), self.path.last_mut()) {
                    // Every event under this key carries it in its path: shared, each one takes a
                    // refcount rather than a copy (#7260), as each takes a reference to the one
                    // key in jq.
                    if let OwnedValue::String(text) = &mut key {
                        text.promote();
                    }
                    *slot = key;
                }
            }
            b',' => {
                if self.last_seen != LastSeen::Value {
                    return Err("Expected value before ','");
                }
                if self.path.is_empty() {
                    return Err("',' not as part of an object or array");
                }
                let after = match self.path.last() {
                    Some(OwnedValue::Int(index)) => OwnedValue::Int(index + 1),
                    Some(OwnedValue::String(_)) => OwnedValue::Null,
                    // this case hits on input like `{,}`, and on `{"a", "b"}` and `{"a":, ...}`
                    _ => return Err("Objects must consist of key:value pairs"),
                };
                if let Some(value) = self.next.take() {
                    self.output = vec![self.path_value(), value];
                }
                if let Some(slot) = self.path.last_mut() {
                    *slot = after;
                }
                self.last_seen = LastSeen::Comma;
            }
            b']' => {
                if self.path.is_empty() {
                    return Err("Unmatched ']' at the top-level");
                }
                if self.last_seen == LastSeen::Comma {
                    return Err("Expected another array element");
                }
                if !self.last_is_number() {
                    return Err("Unmatched ']' in the middle of an object");
                }
                if let Some(value) = self.next.take() {
                    self.output = vec![self.path_value(), value, OwnedValue::Bool(true)];
                } else if self.last_seen != LastSeen::OpenArray {
                    self.output = vec![self.path_value()];
                }
                self.pop_path();
                self.next = None;
                if self.last_seen == LastSeen::OpenArray {
                    // Empty arrays are leaves.
                    self.output = vec![self.path_value(), OwnedValue::array_from(Vec::new())];
                }
                self.last_seen = if self.path.is_empty() {
                    LastSeen::None
                } else {
                    LastSeen::Value
                };
            }
            b'}' => {
                if self.path.is_empty() {
                    return Err("Unmatched '}' at the top-level");
                }
                if self.last_seen == LastSeen::Comma {
                    return Err("Expected another key:value pair");
                }
                if self.last_is_number() {
                    return Err("Unmatched '}' in the middle of an array");
                }
                if let Some(value) = self.next.take() {
                    if !self.last_is_string() {
                        return Err("Objects must consist of key:value pairs");
                    }
                    self.output = vec![self.path_value(), value, OwnedValue::Bool(true)];
                } else {
                    // Perhaps `{"a":[]}`.
                    match self.last_seen {
                        // Looks like `{"a":}`.
                        LastSeen::Colon => return Err("Missing value in key:value pair"),
                        // Looks like `{"a":0,}`.
                        LastSeen::Comma => return Err("Expected another key-value pair"),
                        LastSeen::OpenArray => {
                            return Err("Unmatched '}' in the middle of an array")
                        }
                        LastSeen::Value | LastSeen::OpenObject => {}
                        LastSeen::None => return Err("Unmatched '}'"),
                    }
                    if self.last_seen != LastSeen::OpenObject {
                        self.output = vec![self.path_value()];
                    }
                }
                self.pop_path();
                self.next = None;
                if self.last_seen == LastSeen::OpenObject {
                    // Empty objects are leaves.
                    self.output = vec![self.path_value(), OwnedValue::object()];
                }
                self.last_seen = if self.path.is_empty() {
                    LastSeen::None
                } else {
                    LastSeen::Value
                };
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
        let pattern: Option<&[u8]> = match self.token_buf[0] {
            b't' => Some(b"true"),
            b'f' => Some(b"false"),
            // jq 1.8.2 reads index 1 only when the token has one (`tokenpos > 1`, #7525);
            // 1.7.1 read whatever an earlier token left there.
            b'n' if self.token_len > 1 && self.token_buf[1] == b'u' => Some(b"null"),
            _ => None,
        };
        let value = match pattern {
            Some(pattern) => {
                if &self.token_buf[..self.token_len] != pattern {
                    return Err("Invalid literal");
                }
                match pattern[0] {
                    b't' => OwnedValue::Bool(true),
                    b'f' => OwnedValue::Bool(false),
                    _ => OwnedValue::Null,
                }
            }
            None => {
                // jq NUL-terminates the token in place before its number parser reads it, which
                // scrubs the stale byte read above.
                if self.token_len == self.token_buf.len() {
                    self.token_buf.resize(self.token_buf.len() * 2 + 256, 0);
                }
                self.token_buf[self.token_len] = 0;
                // ... which also means the number parser reads the token as a C string. A bare
                // token holds no NUL (#7966), but an RS asks whether an open string's bytes are a
                // number, and those end at a NUL.
                let token = c_string(&self.token_buf[..self.token_len]);
                if !number_is_valid(token) {
                    return Err("Invalid numeric literal");
                }
                fast_number(token)
            }
        };
        self.value(value)?;
        self.token_len = 0;
        Ok(())
    }

    /// The token between double quotes, as the document parser reads a string.
    fn quoted_token(&self) -> Vec<u8> {
        let mut quoted = Vec::with_capacity(self.token_len + 2);
        quoted.push(b'"');
        quoted.extend_from_slice(&self.token_buf[..self.token_len]);
        quoted.push(b'"');
        quoted
    }

    /// jq's `found_string`: the validation and in-place decode of [`decode_string_in_place`]
    /// (#6513), then the value the string spells.
    fn found_string(&mut self) -> Result<(), &'static str> {
        // The decode overwrites the escapes, and the value of a string that has one is read from
        // them, so that string keeps its text apart.
        let quoted = self.token_buf[..self.token_len]
            .contains(&b'\\')
            .then(|| self.quoted_token());
        decode_string_in_place(&mut self.token_buf[..self.token_len])?;
        // The validation passed. A string with no escape and valid UTF-8 is its own bytes, so it
        // needs neither the checked document parser nor a quoted copy to hand it (#5498).
        let value = match quoted {
            Some(quoted) => materialize(&quoted),
            None => match core::str::from_utf8(&self.token_buf[..self.token_len]) {
                Ok(text) => OwnedValue::string(text),
                Err(_) => materialize(&self.quoted_token()),
            },
        };
        self.value(value)?;
        self.token_len = 0;
        Ok(())
    }
}

/// A pending event (`[path]` or `[path, value]`) as an array, moved into a block of its own size
/// rather than converting the `Vec` (#7260): an exactly sized `Vec` would be grown by the block's
/// header, a `realloc` per event that the Apple M4 Pro's allocator made a copy.
fn event_array(output: Vec<OwnedValue>) -> OwnedValue {
    let mut items = output.into_iter();
    let array = match (items.next(), items.next(), items.next()) {
        (Some(path), None, _) => ArrayVec::from_array([path]),
        (Some(path), Some(value), None) => ArrayVec::from_array([path, value]),
        (first, second, third) => first
            .into_iter()
            .chain(second)
            .chain(third)
            .chain(items)
            .collect(),
    };
    OwnedValue::Array(array)
}

/// The number a token spells, read as the document path reads it but without that path's index
/// build and re-parse (#5498): the literal keeps its spelling, so `1.0`, `1e2` and `-0` print as
/// they were written. A token `from_number_bytes` cannot read (it answers `null`, which no number
/// is) goes to [`materialize`], which decides what it is.
fn fast_number(token: &[u8]) -> OwnedValue {
    match OwnedValue::from_number_bytes::<succinctly::jq::JqSemantics>(token) {
        OwnedValue::Null => materialize(token),
        number => number,
    }
}

/// The value a token spells, built by the checked document parser so that it reads exactly as the
/// same text would in a document: a number keeps its literal, a string its escapes decoded, and an
/// invalid byte becomes U+FFFD the way jq's `jv_string_sized` makes it.
pub(crate) fn materialize(token: &[u8]) -> OwnedValue {
    let substituted;
    let bytes = if succinctly::text::utf8::validate_utf8(token).is_ok() {
        token
    } else {
        substituted = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(token);
        substituted.as_bytes()
    };
    crate::cli::jq_runner::json_bytes_to_owned_value_checked(bytes).unwrap_or(OwnedValue::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_one(input: &[u8]) -> StreamErrorsRead {
        read(&[(None, input.to_vec())])
    }

    /// The events the reader yielded before the first parse error, each with the lines it had read.
    fn before_fault(input: &str) -> Vec<(String, usize)> {
        let read = read_one(input.as_bytes());
        let Some(end) = read.first_error else {
            return Vec::new();
        };
        read.values
            .iter()
            .zip(read.locations.iter().map(|&(_, lines)| lines))
            .take(end)
            .map(|(event, lines)| (event.to_json(), lines))
            .collect()
    }

    /// The events and the warnings `--seq --stream` (`--stream-errors` when `events`) reads.
    fn seq_events(input: &str, slurp: bool, events: bool) -> (Vec<String>, Vec<String>) {
        let read = read_seq(&[(None, input.as_bytes().to_vec())], slurp, events, false);
        (
            read.values.iter().map(OwnedValue::to_json).collect(),
            read.faults.into_iter().map(|fault| fault.message).collect(),
        )
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    /// #6115: a record gives the events its bytes complete, so one cut short gives those before the
    /// cut, and the fault is a warning of its own (rows captured from jq 1.7.1).
    #[test]
    fn a_seq_record_gives_the_events_before_its_fault_6115() {
        assert_eq!(
            seq_events("\u{1e}[1]\n\u{1e}{\"a\":2}\n", false, false),
            (
                strings(&["[[0],1]", "[[0]]", "[[\"a\"],2]", "[[\"a\"]]"]),
                vec![]
            )
        );
        assert_eq!(
            seq_events("\u{1e}[1,\n\u{1e}{\"a\":2}\n", false, false),
            (
                strings(&["[[0],1]", "[[\"a\"],2]", "[[\"a\"]]"]),
                strings(&["Truncated value at line 2, column 1"])
            )
        );
        assert_eq!(
            seq_events("\u{1e}[1,2", false, false),
            (
                strings(&["[[0],1]"]),
                strings(&["Unfinished JSON term at EOF at line 1, column 5"])
            )
        );
    }

    /// #6115: under `--stream-errors` the fault is an event, with the path where the parser stood,
    /// and text with no RS byte is abandoned at EOF.
    #[test]
    fn a_seq_fault_is_an_event_under_stream_errors_6115() {
        assert_eq!(
            seq_events("\u{1e}[1,2\u{1e}[3]\n", false, true),
            (
                strings(&[
                    "[[0],1]",
                    "[\"Truncated value at line 1, column 6\",[1]]",
                    "[[0],3]",
                    "[[0]]"
                ]),
                vec![]
            )
        );
        assert_eq!(
            seq_events("null", false, true),
            (
                strings(&["[\"Unfinished abandoned text at EOF at line 1, column 4\",[]]"]),
                vec![]
            )
        );
    }

    /// #6115: `-s` closes its array at the call that empties jq's buffer, and a fault earlier in
    /// that buffer moves the call past the events the last byte left pending.
    #[test]
    fn a_seq_slurp_closes_its_array_after_the_faults_6115() {
        assert_eq!(
            seq_events("\u{1e}[1]\n\u{1e}[2", true, false),
            (
                strings(&["[[[0],1],[[0]]]"]),
                strings(&["Unfinished JSON term at EOF at line 2, column 3"])
            )
        );
        let (values, faults) = seq_events("\u{1e}\"u\u{1e}]tu}-:][1]", true, false);
        assert_eq!(values, strings(&["[[[0],1],[[0]]]"]));
        assert_eq!(faults.len(), 5);
    }

    /// #6115: the fault that comes after the slurped array, and the one that costs the array its
    /// position.
    #[test]
    fn a_seq_slurp_reports_where_each_fault_fell_6115() {
        let read = read_seq(&[(None, b"\x1e[1]\n\x1e[2".to_vec())], true, false, false);
        assert_eq!(read.faults.len(), 1);
        assert_eq!(read.locations, vec![(0, CLOSED)]);
        assert!(!read.faults[0].after_array);
        let read = read_seq(
            &[(None, b"\x1e[1]\n\x1e[2]\n".to_vec())],
            true,
            false,
            false,
        );
        assert!(read.faults.is_empty());
        assert_ne!(read.locations[0].1, CLOSED);
    }

    /// A `Read` that hands over `limit` bytes at most per call, as a pipe does.
    struct Trickle {
        data: Vec<u8>,
        pos: usize,
        limit: usize,
    }

    impl std::io::Read for Trickle {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = out.len().min(self.limit).min(self.data.len() - self.pos);
            out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    type Observed = (
        Vec<(String, (usize, usize), Option<String>)>,
        (usize, (usize, usize), Option<usize>),
    );

    fn observe<R: RefillSource>(mut reader: Reader<R>) -> Observed {
        let mut yielded = Vec::new();
        while let Some(item) = reader.next_yielded() {
            yielded.push((item.value.to_json(), item.location, item.error));
        }
        let end = reader.end();
        (yielded, (end.inside, end.slurp_at, end.open_at_end))
    }

    /// #5498: the chunked reader makes the refills the in-memory one makes, however the underlying
    /// reads are cut, so every input, location and the end of the stream agree.
    #[test]
    fn a_chunked_reader_yields_what_the_in_memory_reader_does_5498() {
        let long_line = format!("[{}1]\n[2]\n", "1,".repeat(3000));
        let exact: String = format!("[{}]\n{{\"a\":1}}\n", "1".repeat(4095 - 3)); // 4095-byte first line
        let one_over: String = format!("[{}]\n7", "1".repeat(4096 - 3));
        // #6760: a source whose last read fills the buffer with no newline, one that ends in a
        // NUL at the buffer's edge, and each followed by another source or by none.
        let full: String = format!("[{}]", "1".repeat(4095 - 2));
        let full_nul: String = format!("[{}\u{0}", "1".repeat(4095 - 2));
        let streams: Vec<Vec<&str>> = vec![
            vec![&full],
            vec![&full, "[2]"],
            vec![&full, "", "[2]"],
            vec!["[1]\n", &full, "}\n", "[3"],
            vec![&full_nul, "[2]"],
            vec![&full, &full, "7"],
            vec![""],
            vec!["1"],
            vec!["[1,2]"],
            vec!["[1,2]\n"],
            vec!["{\"a\":[1,{\"b\":null}],\"c\":\"x\"}\n\"s\"\n3\n"],
            vec!["[1,\n}\n]\n}\n7"],
            vec!["\u{feff}[1]\n"],
            vec!["[1,", "2]\n"],
            vec!["", "[1]", "", "\n[2]", ""],
            vec!["1", "2", "3 }", "4\n"],
            vec!["tru", "e\n[", "]\n"],
            vec!["[1]\n", "}\n", "[2"],
            vec!["a\u{0}b [1]\n", "[2]\u{0}[3]"],
            vec![&long_line],
            vec![&exact],
            vec![&one_over],
            vec![&long_line, &exact, "7"],
            vec!["\"x\ny\"\n[1]\n", "{\"a\"}\n"],
            vec!["\"\u{e9}\u{20ac}\"\n[\"\u{1f600}\"]\n"],
        ];
        let mut compared = 0;
        for files in &streams {
            let sources: Vec<(Option<usize>, Vec<u8>)> = files
                .iter()
                .enumerate()
                .map(|(i, text)| (Some(i), text.as_bytes().to_vec()))
                .collect();
            let want = observe(Reader::new(&sources));
            for limit in [1, 2, 3, 7, 64, 100_000] {
                for capacity in [1, 3, 16, 8192] {
                    let openers: Vec<Opener> = files
                        .iter()
                        .map(|text| -> Opener {
                            let data = text.as_bytes().to_vec();
                            Box::new(move || -> std::io::Result<Box<dyn std::io::BufRead>> {
                                Ok(Box::new(std::io::BufReader::with_capacity(
                                    capacity,
                                    Trickle {
                                        data,
                                        pos: 0,
                                        limit,
                                    },
                                )))
                            })
                        })
                        .collect();
                    let got = observe(Reader::from_source(ChunkedSources::new(openers)));
                    assert_eq!(
                        got, want,
                        "{files:?} read {limit} at a time through {capacity}"
                    );
                    if files
                        .iter()
                        .any(|text| text.contains('[') || text.contains('{'))
                    {
                        assert!(!got.0.is_empty(), "{files:?} yields inputs");
                    }
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, streams.len() * 6 * 4);
    }

    /// A `Read` that counts its calls, to see when the chunked reader reads.
    struct Counting {
        data: Vec<u8>,
        pos: usize,
        reads: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl std::io::Read for Counting {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.reads.set(self.reads.get() + 1);
            let n = out.len().min(self.data.len() - self.pos);
            out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    /// #5498: a line is handed over without a read to find out whether another follows, so a pipe
    /// from a producer that writes a line and waits gets that line's events at once.
    #[test]
    fn a_line_is_handed_over_before_the_source_is_read_again_5498() {
        let reads = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = std::rc::Rc::clone(&reads);
        let opener: Opener = Box::new(move || {
            Ok(Box::new(std::io::BufReader::with_capacity(
                8192,
                Counting {
                    data: b"[1]\n[2]\n".to_vec(),
                    pos: 0,
                    reads: counter,
                },
            )))
        });
        let mut sources = ChunkedSources::new(vec![opener]);
        let mut buf = Vec::new();
        let first = sources.next_refill(&mut buf).expect("a first refill");
        assert_eq!(
            (buf.as_slice(), first.newline, first.is_last),
            (&b"[1]\n"[..], true, false)
        );
        assert_eq!(
            reads.get(),
            1,
            "the buffer was filled once, and no read looked past the line"
        );
        let second = sources.next_refill(&mut buf).expect("a second refill");
        assert_eq!((buf.as_slice(), second.is_last), (&b"[2]\n"[..], false));
        assert_eq!(reads.get(), 1, "the second line was in the buffer");
        // The closing refill is found by the read that finds the end.
        let closing = sources.next_refill(&mut buf).expect("the closing refill");
        assert_eq!((buf.is_empty(), closing.is_last), (true, true));
        assert_eq!(reads.get(), 2);
        assert!(sources.next_refill(&mut buf).is_none());
    }

    /// #5498: a source opens when it is reached and is dropped when it is read, and one that no
    /// longer opens reads as empty with its error kept.
    #[test]
    fn a_source_opens_when_reached_and_a_failed_open_reads_as_empty_5498() {
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let make = |text: &'static str, opened: std::rc::Rc<std::cell::Cell<usize>>| -> Opener {
            Box::new(move || {
                opened.set(opened.get() + 1);
                Ok(Box::new(std::io::Cursor::new(text.as_bytes().to_vec())))
            })
        };
        let failing: Opener =
            Box::new(|| Err(std::io::Error::new(std::io::ErrorKind::Other, "gone")));
        let mut reader = Reader::from_source(ChunkedSources::new(vec![
            make("[1]\n", std::rc::Rc::clone(&opened)),
            failing,
            make("[2]\n", std::rc::Rc::clone(&opened)),
        ]));
        assert_eq!(opened.get(), 0, "nothing is opened before the first read");
        let first = reader.next_yielded().expect("an input");
        assert_eq!(first.value.to_json(), "[[0],1]");
        assert_eq!(opened.get(), 1);
        let mut rest = Vec::new();
        while let Some(item) = reader.next_yielded() {
            rest.push(item.value.to_json());
        }
        assert_eq!(rest, ["[[0]]", "[[0],2]", "[[0]]"]);
        assert_eq!(opened.get(), 2);
        assert_eq!(
            reader.take_error().map(|e| e.to_string()),
            Some("gone".to_string())
        );
    }

    /// #5498: a read that fails part-way ends its source there and is kept for the caller.
    #[test]
    fn a_read_error_ends_the_source_and_is_kept_5498() {
        struct Failing(usize);
        impl std::io::Read for Failing {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "input/output error",
                    ));
                }
                self.0 -= 1;
                out[..4].copy_from_slice(b"[1]\n");
                Ok(4)
            }
        }
        let opener: Opener = Box::new(|| Ok(Box::new(std::io::BufReader::new(Failing(1)))));
        let mut reader = Reader::from_source(ChunkedSources::new(vec![opener]));
        let mut values = Vec::new();
        while let Some(item) = reader.next_yielded() {
            values.push(item.value.to_json());
        }
        assert_eq!(values, ["[[0],1]", "[[0]]"]);
        assert_eq!(
            reader.take_error().map(|e| e.to_string()),
            Some("input/output error".to_string())
        );
    }

    /// #6591: a first event is complete inside its file when what follows cannot change it. A
    /// bare token or a half-read string waits for the next file; `[1,` has `[[0],1]` however it
    /// goes on, and a fault after the event does not matter.
    #[test]
    fn a_first_event_completes_in_its_file_when_the_next_file_cannot_change_it_6591() {
        for (text, complete) in [
            ("[1,", true),
            ("[1]", true),
            ("[1,2]\n", true),
            ("1\n", true),
            ("\"s\" ", true),
            ("{\"a\":1,", true),
            ("[,", true),
            ("[1", false),
            ("1", false),
            ("\"ab", false),
            ("{\"a\":", false),
            ("[", false),
            ("", false),
            ("  ", false),
            ("tru", false),
            ("nul", false),
            ("\"ab\\", false),
            ("[1,\"x", true),
            ("[1,tru", true),
        ] {
            assert_eq!(
                first_event_completes_in(text.as_bytes()),
                complete,
                "{text:?}"
            );
        }
        // A first event that ends past the first prefix read (4096 bytes) is found by the doubling.
        let mut long = b"[\"".to_vec();
        long.extend(std::iter::repeat(b'x').take(10_000));
        assert!(!first_event_completes_in(&long));
        long.extend_from_slice(b"\",");
        assert!(first_event_completes_in(&long));
        // And one past the limit is not read for: the answer is `false`.
        let mut huge = b"[\"".to_vec();
        huge.extend(std::iter::repeat(b'x').take(FIRST_EVENT_PREFIX_LIMIT + 10));
        huge.extend_from_slice(b"\",");
        assert!(!first_event_completes_in(&huge));
    }

    /// #5498: `--slurp` keeps the location of the last few values only, and of the first error, and
    /// reads the same values as the full read.
    #[test]
    fn a_read_for_slurp_keeps_the_tail_of_the_locations_5498() {
        let events: String = (0..40).map(|n| format!("[{n}]\n")).collect();
        let sources = [(None, events.into_bytes())];
        let (full, slurp) = (read(&sources), read_for_slurp(&sources, false, false));
        let json = |read: &StreamErrorsRead| {
            read.values
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
        };
        assert_eq!(json(&full), json(&slurp));
        assert_eq!((full.inside, full.slurp_at), (slurp.inside, slurp.slurp_at));
        assert_eq!(slurp.locations.len(), SLURP_TAIL);
        assert_eq!(slurp.locations_from, full.values.len() - SLURP_TAIL);
        assert_eq!(slurp.locations[..], full.locations[slurp.locations_from..]);
        assert_eq!(full.locations_from, 0);
        assert!(full.first_fault.is_none() && slurp.first_fault.is_none());
        // The first error's message and location are kept wherever it falls, and a read told to stop
        // there reads no further.
        let broken = [(None, b"[1]\n}\n[2]\n}\n".to_vec())];
        let (full, slurp) = (read(&broken), read_for_slurp(&broken, false, false));
        let stopped = read_for_slurp(&broken, true, false);
        let first = full.first_error.expect("a fault");
        assert_eq!(
            full.first_fault.as_ref().map(|f| f.1),
            Some(full.locations[first])
        );
        assert_eq!(full.first_fault, slurp.first_fault);
        assert_eq!(full.first_fault, stopped.first_fault);
        assert_eq!(stopped.values.len(), first + 1);
        assert!(stopped.values.len() < full.values.len());
    }

    /// #5498: what jq's `--slurp` loop leaves after its array stays within the locations
    /// [`read_for_slurp`] keeps, for the shapes that end a stream in different ways.
    #[test]
    fn the_values_after_the_slurp_array_fit_the_kept_locations_5498() {
        for stream in [
            "",
            "1",
            "1 2",
            "[1,2]",
            "[1,2]\n",
            "[1,[2]]",
            "{\"a\":1}",
            "{\"a\":[1,2]}",
            "[[1,2],[3]]",
            "[1,2",
            "}",
            "}}}}}}}}}}",
            "[1,2] }",
            "[1,\n}\n}\n}\n]",
            "tru",
            "1 2 3 4 5 6 7 8 9 10 11 12",
            "[]",
            "{}",
            "[[],{}]",
            "\"x\"",
            "[\"a\",\"b\"]\n[\"c\"]",
        ] {
            let read = read_for_slurp(&[(None, stream.as_bytes().to_vec())], false, false);
            assert!(read.inside >= read.locations_from, "{stream:?}");
            assert!(read.values.len() - read.inside <= SLURP_TAIL, "{stream:?}");
        }
    }

    /// The fast paths (#5498) must build what the checked document parser builds, to the literal:
    /// a number keeps its spelling, a string its decoded text.
    #[test]
    fn the_scalar_fast_paths_agree_with_the_document_parser_5498() {
        let numbers = [
            "0",
            "-0",
            "1",
            "-1",
            "9",
            "10",
            "007",
            "-007",
            "00",
            "1.0",
            "1e2",
            "-1E+2",
            "0.5",
            ".5",
            "-.5",
            "1.",
            "1.50",
            "0e0",
            "1e400",
            "-1e400",
            "1E-400",
            "123456789012345678",
            "-123456789012345678",
            "1234567890123456789",
            "9223372036854775807",
            "9223372036854775808",
            "-9223372036854775808",
            "100000000000000000000",
            "0.1e1",
            "1e5",
            "1e-5",
            "12345678901234567890.5",
        ];
        let mut compared = 0;
        for text in numbers {
            if !number_is_valid(text.as_bytes()) {
                continue;
            }
            compared += 1;
            let (fast, slow) = (fast_number(text.as_bytes()), materialize(text.as_bytes()));
            assert_eq!(fast.to_json(), slow.to_json(), "{text}");
            assert_eq!(
                core::mem::discriminant(&fast),
                core::mem::discriminant(&slow),
                "{text}"
            );
            assert_eq!(fast.number_str(), slow.number_str(), "{text}");
        }
        // The spellings the document parser tolerates must be among those compared.
        for text in ["007", ".5", "-.5", "1.", "1e400"] {
            assert!(
                number_is_valid(text.as_bytes()),
                "{text} is no longer a valid token"
            );
        }
        assert!(compared >= 25, "only {compared} spellings were compared");
        // Bytes that are not UTF-8 take the substituting path, not the fast one.
        for bytes in [&b"\"a\xffb\""[..], b"\"\x80\"", b"\"\xe3\x81\""] {
            let events = read_one(&[b"[", bytes, b"]"].concat()).values;
            assert_eq!(
                events[0].to_json(),
                format!("[[0],{}]", materialize(bytes).to_json())
            );
        }
        for input in [
            "\"\"",
            "\"abc\"",
            "\"h\u{e9}llo \u{1F600}\"",
            "\"a b\"",
            "\"\\n\"",
            "\"\\u00e9\"",
            "\"\\ud83d\\ude00\"",
            "\"\\\"\"",
        ] {
            let inner = &input[1..input.len() - 1];
            let events = run(&format!("[{input}]"));
            let expected = materialize(input.as_bytes()).to_json();
            assert_eq!(events[0], format!("[[0],{expected}]"), "{inner}");
        }
    }

    /// #5635: the events a malformed document yielded before its fault, with the lines read.
    #[test]
    fn the_events_before_a_fault_stop_at_the_first_error_5635() {
        let row = |event: &str, lines| (event.to_string(), lines);
        assert_eq!(
            before_fault("[1,2,3 x]"),
            [row("[[0],1]", 0), row("[[1],2]", 0)]
        );
        // The count is of newlines read, so it is 0 on the first line and goes up with each line.
        assert_eq!(
            before_fault("[1,\n2,\n3 x]\n"),
            [row("[[0],1]", 1), row("[[1],2]", 2)]
        );
        assert_eq!(before_fault("{{\"a\":\"b\"}}"), []);
        // A fault in a later document leaves the earlier ones' events in.
        assert_eq!(
            before_fault("[1]\n[3,x"),
            [row("[[0],1]", 1), row("[[0]]", 1), row("[[0],3]", 1)]
        );
    }

    #[test]
    fn no_events_come_before_a_fault_the_parser_does_not_meet_5635() {
        assert_eq!(before_fault("[1,2]\n"), []);
        assert_eq!(before_fault(""), []);
        // Truncation is a fault at EOF: the events are the ones before it.
        assert_eq!(before_fault("[1,2"), [("[[0],1]".to_string(), 0)]);
    }

    fn run(input: &str) -> Vec<String> {
        read_one(input.as_bytes())
            .values
            .iter()
            .map(OwnedValue::to_json)
            .collect()
    }

    #[test]
    fn a_truncated_array_reports_the_events_before_it_and_the_path() {
        assert_eq!(
            run("[1,"),
            [
                "[[0],1]",
                r#"["Unfinished JSON term at EOF at line 1, column 3",[1]]"#
            ]
        );
    }

    #[test]
    fn an_object_key_not_yet_read_is_null_in_the_path() {
        assert_eq!(
            run("{"),
            [r#"["Unfinished JSON term at EOF at line 1, column 1",[null]]"#]
        );
    }

    /// #7966: a NUL outside a string is `Invalid character` at its own column, the token before it
    /// checked first, as jq master (fbee8f4, jqlang/jq#3606) reads it; captured from a driver over
    /// master's `jv_parse.c` with `JV_PARSE_STREAMING`: `2.5`, NUL, `{}` is `Invalid character at
    /// line 1, column 4`, and `tru`, NUL is `Invalid literal at line 1, column 4`. jq 1.7.1 and 1.8.2
    /// read the first as `2.5` and `{}` (#5474: the number parser reads the token as a C string),
    /// and the second as `Invalid literal at line 2, column 0`, at the newline that ended the token.
    #[test]
    fn a_nul_outside_a_string_is_invalid_character_7966() {
        assert_eq!(
            run("2.5\u{0}{}\n"),
            [r#"["Invalid character at line 1, column 4",[]]"#]
        );
        assert_eq!(
            run("tru\u{0}\n"),
            [r#"["Invalid literal at line 1, column 4",[]]"#]
        );
    }

    /// #7966: a NUL in a chunk with no newline is read like any other byte. jq 1.7.1 handed its
    /// parser such a chunk only up to the NUL (`1 `, NUL, `2 3` was `1` alone); jq master gives `1`
    /// and then `Invalid character at line 1, column 3`, with or without the newline.
    #[test]
    fn a_nul_in_a_chunk_with_no_newline_is_read_7966() {
        for input in ["1 \u{0}2 3", "1 \u{0}2 3\n"] {
            assert_eq!(
                run(input),
                ["[[],1]", r#"["Invalid character at line 1, column 3",[]]"#],
                "{input:?}"
            );
        }
    }

    #[test]
    fn the_slurp_array_closes_at_the_call_that_empties_the_buffer() {
        // No final newline: the read ends on the `]` that yields the leaf, so the close is outside.
        let read = read_one(b"[1,2]");
        assert_eq!((read.values.len(), read.inside), (3, 2));
        // A final newline: the close is handed out by a call before the read that hits the end.
        let read = read_one(b"[1,2]\n");
        assert_eq!((read.values.len(), read.inside), (3, 3));
    }

    #[test]
    fn a_value_yielded_after_the_input_is_closed_has_no_location() {
        let read = read_one(b"[1,2]");
        let lines: Vec<usize> = read.locations.iter().map(|&(_, line)| line).collect();
        assert_eq!(lines, [0, 0, CLOSED]);
        assert_eq!(read.open_at_end, None);
        // A newline-terminated end leaves the input open for the call that finds the end.
        assert_eq!(read_one(b"[1,2]\n").open_at_end, Some(1));
    }

    #[test]
    fn a_token_continues_into_the_next_source() {
        let read = read(&[(Some(0), b"[1".to_vec()), (Some(1), b"2]\n".to_vec())]);
        let events: Vec<String> = read.values.iter().map(OwnedValue::to_json).collect();
        assert_eq!(events, ["[[0],12]", "[[0]]"]);
    }

    /// Each row's output was captured from `jq --stream-errors -c .` (jq 1.7.1) and covers one of
    /// the parser's error arms or an event shape.
    #[test]
    #[allow(clippy::literal_string_with_formatting_args)]
    fn every_error_arm_and_event_shape_matches_jq_5474() {
        let rows: &[(&str, &str)] = &[
        ("[1 2]", "[\"Expected separator between values at line 1, column 5\",[0]]\n"),
        ("{[\"a\"]}", "[\"Expected string key after '{', not '[' at line 1, column 2\",[null]]\n"),
        ("{\"x\":\"y\",[\"foo\"]}", "[[\"x\"],\"y\"]\n[\"Expected string key after ',' in object, not '[' at line 1, column 10\",[null]]\n"),
        ("{{\"a\":1}}", "[\"Expected string key after '{', not '{' at line 1, column 2\",[null]]\n"),
        ("{\"x\":\"y\",{\"foo\":\"bar\"}}", "[[\"x\"],\"y\"]\n[\"Expected string key after ',' in object, not '{' at line 1, column 10\",[null]]\n"),
        (":", "[\"':' not as part of an object at line 1, column 1\",[]]\n"),
        ("[1:2]", "[\"':' not as part of an object at line 1, column 3\",[0]]\n"),
        ("{\"a\":1:2}", "[\"Object keys must be strings at line 1, column 7\",[\"a\"]]\n"),
        ("{1:2}", "[\"Object keys must be strings at line 1, column 3\",[null]]\n"),
        ("{\"a\" \"b\"}", "[\"Expected separator between values at line 1, column 8\",[null]]\n"),
        ("1:2", "[\"':' not as part of an object at line 1, column 2\",[]]\n"),
        ("{,}", "[\"Expected value before ',' at line 1, column 2\",[null]]\n"),
        ("{\"a\",1}", "[\"Objects must consist of key:value pairs at line 1, column 5\",[null]]\n"),
        ("[,]", "[\"Expected value before ',' at line 1, column 2\",[0]]\n"),
        (",", "[\"Expected value before ',' at line 1, column 1\",[]]\n"),
        ("[1,,2]", "[[0],1]\n[\"Expected value before ',' at line 1, column 4\",[1]]\n"),
        ("]", "[\"Unmatched ']' at the top-level at line 1, column 1\",[]]\n"),
        ("[1,2,]", "[[0],1]\n[[1],2]\n[\"Expected another array element at line 1, column 6\",[2]]\n"),
        ("{\"a\":[1]]}", "[[\"a\",0],1]\n[[\"a\",0]]\n[\"Unmatched ']' in the middle of an object at line 1, column 9\",[\"a\"]]\n"),
        ("}", "[\"Unmatched '}' at the top-level at line 1, column 1\",[]]\n"),
        ("{\"a\":1,}", "[[\"a\"],1]\n[\"Expected another key:value pair at line 1, column 8\",[null]]\n"),
        ("{\"a\":}", "[\"Missing value in key:value pair at line 1, column 6\",[\"a\"]]\n"),
        ("{\"a\":1]", "[\"Unmatched ']' in the middle of an object at line 1, column 7\",[\"a\"]]\n"),
        ("[}", "[\"Unmatched '}' in the middle of an array at line 1, column 2\",[0]]\n"),
        ("[1}", "[\"Unmatched '}' in the middle of an array at line 1, column 3\",[0]]\n"),
        ("{1}", "[\"Objects must consist of key:value pairs at line 1, column 3\",[null]]\n"),
        ("{\"a\"}", "[\"Objects must consist of key:value pairs at line 1, column 5\",[null]]\n"),
        ("[1,2] }", "[[0],1]\n[[1],2]\n[[1]]\n[\"Unmatched '}' at the top-level at line 1, column 7\",[]]\n"),
        ("\"\\x\"", "[\"Invalid escape at line 1, column 4\",[]]\n"),
        ("\"\\u12\"", "[\"Invalid \\\\uXXXX escape at line 1, column 6\",[]]\n"),
        ("\"\\u12zz\"", "[\"Invalid characters in \\\\uXXXX escape at line 1, column 8\",[]]\n"),
        ("\"\\ud800x\"", "[\"Invalid \\\\uXXXX\\\\uXXXX surrogate pair escape at line 1, column 9\",[]]\n"),
        ("\"\\ud800\\u0041\"", "[\"Invalid \\\\uXXXX\\\\uXXXX surrogate pair escape at line 1, column 14\",[]]\n"),
        ("\"a\tb\"", "[\"Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 5\",[]]\n"),
        ("tru", "[\"Invalid literal at EOF at line 1, column 3\",[]]\n"),
        ("nul", "[\"Invalid literal at EOF at line 1, column 3\",[]]\n"),
        ("1e", "[\"Invalid numeric literal at EOF at line 1, column 2\",[]]\n"),
        ("-", "[\"Invalid numeric literal at EOF at line 1, column 1\",[]]\n"),
        ("\"abc", "[\"Unfinished string at EOF at line 1, column 4\",[]]\n"),
        ("[1,2", "[[0],1]\n[\"Unfinished JSON term at EOF at line 1, column 4\",[1]]\n"),
        ("[[]]", "[[0],[]]\n[[0]]\n"),
        ("{\"a\":{}}", "[[\"a\"],{}]\n[[\"a\"]]\n"),
        ("[[1],[2]]", "[[0,0],1]\n[[0,0]]\n[[1,0],2]\n[[1,0]]\n[[1]]\n"),
        ("{\"a\":[]}", "[[\"a\"],[]]\n[[\"a\"]]\n"),
        ("{\"a\":{\"b\":[]}}", "[[\"a\",\"b\"],[]]\n[[\"a\",\"b\"]]\n[[\"a\"]]\n"),
        ("[{}]", "[[0],{}]\n[[0]]\n"),
        ("{\"a\":1,\"b\":[2,3]}", "[[\"a\"],1]\n[[\"b\",0],2]\n[[\"b\",1],3]\n[[\"b\",1]]\n[[\"b\"]]\n"),
        ("\"\\ud83d\\ude00\"", "[[],\"😀\"]\n"),
        ];
        for (input, want) in rows {
            let got: String = run(input).iter().map(|line| format!("{line}\n")).collect();
            assert_eq!(got, *want, "{input:?}");
        }
    }

    #[test]
    fn an_empty_source_is_a_refill_that_hands_out_what_the_last_byte_left() {
        // `[1]` leaves its close pending after the last byte; the empty source after it is the
        // call that hands it out, at that source's own position.
        let read = read(&[(Some(0), b"[1]".to_vec()), (Some(1), Vec::new())]);
        let events: Vec<String> = read.values.iter().map(OwnedValue::to_json).collect();
        assert_eq!(events, ["[[0],1]", "[[0]]"]);
        assert_eq!(read.locations, [(0, 0), (1, 0)]);
        assert_eq!(read.inside, 2);
        // An empty input has no value, and nothing to slurp.
        assert_eq!(read_one(b"").values.len(), 0);
    }

    /// The refills as the reader first found them: the whole list up front, one `Vec` entry per
    /// line of the input. The cursor must hand out the same refills one at a time (#5498).
    fn reference_refills(
        sources: &[(Option<usize>, Vec<u8>)],
    ) -> Vec<(usize, Vec<u8>, bool, bool)> {
        let mut refills: Vec<(usize, Vec<u8>, bool, bool)> = Vec::new();
        for (index, (_, raw)) in sources.iter().enumerate() {
            let last_source = index + 1 == sources.len();
            let lens: Vec<usize> = crate::cli::jq_seq_reader::fgets_chunk_lens(raw).collect();
            if lens.is_empty() {
                refills.push((index, Vec::new(), false, last_source));
                continue;
            }
            let mut start = 0;
            for (k, &len) in lens.iter().enumerate() {
                let chunk = &raw[start..start + len];
                start += len;
                let newline = chunk.ends_with(b"\n");
                let hit_eof = !newline && len < JQ_READER.read_len;
                refills.push((
                    index,
                    chunk.to_vec(),
                    newline,
                    last_source && k + 1 == lens.len() && hit_eof,
                ));
                // #6760: a last chunk that filled the buffer is followed by a read that returns
                // nothing, in the same source.
                if !last_source && k + 1 == lens.len() && !newline && len == JQ_READER.read_len {
                    refills.push((index, Vec::new(), false, false));
                }
            }
        }
        if let Some(last) = refills.last() {
            if !last.3 {
                refills.push((last.0, Vec::new(), false, true));
            }
        }
        refills
    }

    /// #5498: the cursor finds the refills the up-front list held, over sources that end on a
    /// newline, in the middle of a line, exactly on a full buffer, past one, with NULs, or empty.
    #[test]
    fn the_refill_cursor_hands_out_the_refills_the_list_held() {
        let long = |n: usize, tail: &[u8]| {
            let mut v = vec![b'a'; n];
            v.extend_from_slice(tail);
            v
        };
        let pieces: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"1".to_vec(),
            b"1\n".to_vec(),
            b"[1,2]\n[3]\n".to_vec(),
            b"[1,2]\n[3]".to_vec(),
            b"\n".to_vec(),
            b"\n\n\n".to_vec(),
            b"a\0b\n".to_vec(),
            b"a\0b".to_vec(),
            long(JQ_READER.read_len - 1, b"\n"),
            long(JQ_READER.read_len, b""),
            long(JQ_READER.read_len - 1, b"\0"),
            long(JQ_READER.read_len, b"\n"),
            long(JQ_READER.read_len + 1, b""),
            long(2 * JQ_READER.read_len, b"\nx"),
            long(JQ_READER.read_len - 1, b"x\ny"),
        ];
        let mut cases: Vec<Vec<(Option<usize>, Vec<u8>)>> = vec![Vec::new()];
        for a in &pieces {
            cases.push(vec![(Some(0), a.clone())]);
            for b in &pieces {
                cases.push(vec![(Some(0), a.clone()), (Some(1), b.clone())]);
            }
        }
        cases.push(vec![
            (None, pieces[3].clone()),
            (None, Vec::new()),
            (None, pieces[10].clone()),
        ]);
        for sources in cases {
            let want = reference_refills(&sources);
            let mut cursor = RefillCursor::default();
            let mut got = Vec::new();
            while let Some(r) = cursor.next(&sources) {
                got.push((r.source, r.bytes.to_vec(), r.newline, r.is_last));
            }
            assert_eq!(
                got,
                want,
                "{:?}",
                sources.iter().map(|s| s.1.len()).collect::<Vec<_>>()
            );
            assert!(
                cursor.next(&sources).is_none(),
                "the cursor stays at the end"
            );
        }
    }

    /// #5498: handing the inputs out one at a time ends in the state the batch read reported.
    #[test]
    fn a_reader_pulled_one_input_at_a_time_ends_as_the_batch_read_does() {
        let sources = vec![
            (Some(0), b"[1,2]\n{\"a\" 2}\n[3".to_vec()),
            (Some(1), b"]\n4 5\n".to_vec()),
        ];
        let batch = read(&sources);
        let mut reader = Reader::new(&sources);
        let mut pulled = Vec::new();
        while let Some(item) = reader.next() {
            pulled.push(item);
        }
        let end = reader.end();
        assert_eq!(pulled.len(), batch.values.len());
        for (i, (value, location)) in pulled.iter().enumerate() {
            assert_eq!(value.to_json(), batch.values[i].to_json());
            assert_eq!(*location, batch.locations[i]);
        }
        assert_eq!(end.inside, batch.inside);
        assert_eq!(end.slurp_at, batch.slurp_at);
        assert_eq!(end.open_at_end, batch.open_at_end);
        assert_eq!(end.first_error, batch.first_error);
        assert!(reader.next().is_none(), "a finished reader stays finished");
    }

    /// #7260: within a refill, too, the parser reads only a few events past the one handed out: a
    /// line of a few hundred events is not built ahead of the reads, and every event still comes out,
    /// in order, where it did.
    #[test]
    fn a_refill_is_fed_only_as_far_as_the_value_handed_out_7260() {
        let line = format!(
            "[{}]\n",
            (0..400)
                .map(|i| format!("{{\"k\":{i}}}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(line.len() < 4095, "one refill");
        let sources = vec![(Some(0), line.clone().into_bytes())];
        let mut reader = Reader::new(&sources);
        let (first, _) = reader.next().expect("a first input");
        assert_eq!(first.to_json(), r#"[[0,"k"],0]"#);
        // The byte that completes an event can complete a second (a leaf and its container's close).
        assert!(
            reader.parser.pending.len() <= PAUSE_EVENTS + 1,
            "{} pending",
            reader.parser.pending.len()
        );
        let mut paused = Vec::new();
        paused.push((first.to_json(), (0, 1)));
        while let Some((value, at)) = reader.next() {
            assert!(reader.parser.pending.len() <= PAUSE_EVENTS + 1);
            paused.push((value.to_json(), at));
        }
        // What `jq -c --stream .` prints for the line, every event at line 1 of source 0.
        let mut expected: Vec<(String, (usize, usize))> = (0..400)
            .flat_map(|i| [format!(r#"[[{i},"k"],{i}]"#), format!(r#"[[{i},"k"]]"#)])
            .map(|event| (event, (0, 1)))
            .collect();
        expected.push(("[[399]]".to_string(), (0, 1)));
        assert_eq!(paused, expected);
    }

    /// #5498: a reader that has handed out one input has fed the parser the refills that
    /// completed it and no more, and holds none of the values after it.
    #[test]
    fn a_reader_feeds_the_parser_only_as_far_as_the_input_asked_for() {
        let lines: String = (0..5000).map(|i| format!("[{i}]\n")).collect();
        let sources = vec![(Some(0), lines.into_bytes())];
        let total = sources[0].1.len();
        let mut reader = Reader::new(&sources);
        let (first, _) = reader.next().expect("a first input");
        assert_eq!(first.to_json(), "[[0],0]");
        assert!(
            reader.source.cursor.pos < 64,
            "{} of {total} bytes fed",
            reader.source.cursor.pos
        );
        // `[0]` completed two events (the leaf and the close); the second waits in the queue.
        assert_eq!(reader.parser.pending.len(), 1);
        assert_eq!(reader.next().expect("the close").0.to_json(), "[[0]]");
        assert!(reader.source.cursor.pos < 64);
        // Reading on to the end hands out every event and then nothing.
        let mut count = 2;
        while reader.next().is_some() {
            count += 1;
        }
        assert_eq!(count, 10_000);
        assert!(
            reader.source.cursor.source == sources.len() && reader.source.cursor.closed,
            "the cursor has moved past the last source"
        );
    }

    /// #6005: the faults jq's slurp loop meets come before the array, the array holds the events on
    /// both sides of a fault, and what the loop left for the calls after it comes out in order.
    #[test]
    fn a_deferred_slurp_sets_the_faults_apart_from_the_events_6005() {
        let read = |streams: &[&[u8]]| {
            let sources: Vec<(Option<usize>, Vec<u8>)> = streams
                .iter()
                .enumerate()
                .map(|(i, bytes)| (Some(i), bytes.to_vec()))
                .collect();
            // jq 1.7.1's reads, which a list that ends in a file that did not open keeps.
            read_for_deferred_slurp(&sources, true)
        };
        let shape = |read: &DeferredSlurp| {
            let after: Vec<String> = read
                .after
                .iter()
                .map(|item| match item {
                    Afterwards::Value(_, _) => "value".to_string(),
                    Afterwards::Fault(message, _) => message.clone(),
                })
                .collect();
            (read.array.len(), read.before.len(), after)
        };
        // Nothing to read: an empty array.
        assert_eq!(shape(&read(&[b""])), (0, 0, vec![]));
        // A clean stream is the array, and the close of the last container that jq 1.7.1's loop
        // still held when it closed the array.
        assert_eq!(shape(&read(&[b"1 [2]"])), (2, 0, vec!["value".to_string()]));
        // jq 1.8 puts that close in the array (#7523), unless the list ends in a file that did not
        // open.
        let sources = vec![(Some(0), b"1 [2]".to_vec())];
        assert_eq!(
            shape(&read_for_deferred_slurp(&sources, false)),
            (3, 0, vec![])
        );
        // A fault in the middle comes before the array, which holds the events around it.
        assert_eq!(shape(&read(&[b"1 2 }\n3"])), (3, 1, vec![]));
        // Two faults are two calls before the array.
        assert_eq!(shape(&read(&[b"1 }\n2 }\n3"])), (3, 2, vec![]));
        // A fault at the end of the stream is the call after the array, in jq 1.7.1.
        let eof = read(&[b"1 [2,"]);
        assert_eq!(eof.array.len(), 2);
        assert_eq!(eof.before.len(), 0);
        assert!(
            matches!(eof.after.as_slice(), [Afterwards::Fault(m, _)] if m.starts_with("Unfinished JSON term"))
        );
        // jq 1.8 meets that fault before the array closes (#7807): it is raised first.
        let sources = vec![(Some(0), b"1 [2,".to_vec())];
        assert_eq!(
            shape(&read_for_deferred_slurp(&sources, false)),
            (2, 1, vec![])
        );
        // Only faults: an empty array, and each fault before it.
        assert_eq!(shape(&read(&[b"}\n}"])), (0, 2, vec![]));
    }

    /// #7567: every event of a deep path shares the parser's, so the closing events of a document
    /// nested `n` deep cost `O(n)` in all. A path copied per event, as it was (and still is below
    /// `SHARE_PATH_FROM`), holds its storage alone, which `is_shared` tells apart; the events
    /// themselves are unchanged.
    #[test]
    fn the_events_of_a_deep_document_share_one_path_7567() {
        let depth = 200;
        let text = format!("{}{}\n", "[".repeat(depth), "]".repeat(depth));
        let read = read(&[(None, text.into_bytes())]);
        let paths: Vec<&ArrayVec> = read
            .values
            .iter()
            .map(|event| match event.as_array().and_then(|e| e.first()) {
                Some(OwnedValue::Array(path)) => path,
                other => panic!("an event's path, not {other:?}"),
            })
            .collect();
        // The empty innermost array as a leaf, then a close at every level but the innermost
        // (jq 1.7.1: `[[[]]]` is `[[0,0],[]]`, `[[0,0]]`, `[[0]]`).
        assert_eq!(paths.len(), depth);
        assert_eq!(paths[0].len(), depth - 1);
        for (at, path) in paths.iter().enumerate() {
            assert_eq!(path.len(), depth - at.max(1), "event {at}");
            assert!(
                path.iter().all(|step| *step == OwnedValue::Int(0)),
                "event {at}"
            );
            // From `SHARE_PATH_FROM` deep the events share the path; a shallower one is a copy
            // of its own, as every path was before, so shallow streams take the old code.
            assert_eq!(
                path.is_shared(),
                path.len() >= SHARE_PATH_FROM,
                "event {at}, {} deep",
                path.len()
            );
        }
        assert_eq!(
            read_values("[[[]]]"),
            strings(&["[[0,0],[]]", "[[0,0]]", "[[0]]"])
        );
        // jq 1.7.1: `jq -c --stream . <<< '{"a":{"b":[1,{"c":2}]}}'`.
        let read_obj = read_values(r#"{"a":{"b":[1,{"c":2}]}}"#);
        assert_eq!(
            read_obj,
            strings(&[
                r#"[["a","b",0],1]"#,
                r#"[["a","b",1,"c"],2]"#,
                r#"[["a","b",1,"c"]]"#,
                r#"[["a","b",1]]"#,
                r#"[["a","b"]]"#,
                r#"[["a"]]"#,
            ])
        );
    }

    fn read_values(text: &str) -> Vec<String> {
        read(&[(None, text.as_bytes().to_vec())])
            .values
            .iter()
            .map(OwnedValue::to_json)
            .collect()
    }
}
