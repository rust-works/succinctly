//! jq's `--stream` and `--stream-errors` reader (#5474, #5498; ADR-0033 step 9b, #7987).
//!
//! `--stream` hands the program jq's `tostream` events as its streaming parser returns them, and
//! `--stream-errors` changes one thing about it: a parse error is not raised, it becomes the next
//! input, an array `[message, path]` whose `path` is where the streaming parser stood (`null` for an
//! object key it has not read yet). The events a malformed document produced before its fault, and
//! the path at the fault, are properties of jq's own incremental parser and of the reader that feeds
//! it, so no whole-document parse can give them.
//!
//! Since #7987's step 9b both are read through the reader model (`jq_runner/reader_model.rs`): one
//! [`StreamSession`] over jq's streaming token function (`jv_parse`'s [`Events`], the port of
//! `stream_token` and `stream_check_done`), fed one `fgets` read at a time from the sources. Every
//! edge of the stream is that model's to decide, as it is on the other routes: the byte-order mark,
//! each fault and where it is raised, a NUL (E2), the 4,095-byte reads and the file seams, `--seq`'s
//! wait for a record separator, the position each input is read at, and under `--slurp` where jq's
//! loop closes its array (the profile's listed exception, [`Slurp::reads_to_close`]). This module
//! only builds what the model hands back:
//!
//! - [`OwnedPath`] is the streaming parser's [`PathSink`]: it keeps `p->path` and the scalar in
//!   `p->next` as the values the program reads, with #7260's fast paths (a number read from its
//!   token, a string with no escape taken as its bytes, a key shared by every event under it) and
//!   #7567's shared deep paths, so each event is built once, as the parser decides it.
//! - [`Reader`] hands those events out one at a time, holding one read's worth of them, over the
//!   bytes already read ([`MemorySources`]) or files and stdin read as they are reached
//!   ([`ChunkedSources`], #5498): what is held is the file being read and one read, not the input.
//! - [`read`], [`read_for_slurp`], [`read_seq`] and [`read_for_deferred_slurp`] are the whole reads
//!   the routes that slurp, or read `--seq`, make.
//!
//! What it keeps from jq on purpose, all the model's: the input is read a line at a time (jq feeds
//! its parser one `fgets` read, a line or 4,095 bytes, and on an error drops what is left of it); a
//! value that completes on the byte that then fails is lost (`1}` reports `Unmatched '}' at the
//! top-level` without `[[],1]`); there is no depth limit (`stream_token` checks none); and a token
//! that ends a file continues in the next one.

use crate::cli::jq_reader_profile::JQ_READER;
use crate::cli::jq_runner::reader_model::{
    Answer, Held, Item, Position, ReadMode, ReaderState, Slurp, Source, Stop, StreamSession,
};
use succinctly::jq::jv_parse::{Event, Events, FaultPlace, JvParser, Kind, Leaf, PathSink, Top};
use succinctly::jq::{ArrayVec, OwnedValue};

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
    /// How many of `values` jq's `--slurp` loop puts in its array ([`ReadEnd::inside`]).
    pub(crate) inside: usize,
    /// Where jq stood when it closed the array: a source index and a line count.
    pub(crate) slurp_at: (usize, usize),
    /// See [`ReadEnd::open_at_end`].
    pub(crate) open_at_end: Option<usize>,
    /// The index in `values` of the first parse error jq turned into an input, if there was one.
    #[cfg(test)]
    pub(crate) first_error: Option<usize>,
}

/// The line count of a value yielded once jq's input is closed.
pub(crate) const CLOSED: usize = usize::MAX;

/// Opens one source when the reader reaches it.
pub(crate) type Opener = Box<dyn FnOnce() -> std::io::Result<Box<dyn std::io::BufRead>>>;

/// What the reader does once, when it asks for more past the last source (#6485): it says what jq
/// says of the files at the end of the list that would not open. At most one.
pub(crate) type Tail = Vec<Box<dyn FnOnce()>>;

/// Where the [`Reader`]'s bytes come from: a [`Source`] the session reads one `fgets` read at a
/// time, which may fail part-way when it reads a file or stdin.
pub(crate) trait StreamSource: Source {
    /// The first read error that ended a source early, if one did: a source read from a file or
    /// stdin can fail part-way, where one already read cannot.
    fn take_error(&mut self) -> Option<std::io::Error> {
        None
    }
}

impl Source for Box<dyn StreamSource> {
    fn files(&self) -> usize {
        (**self).files()
    }

    fn start_of(&self, file: usize) -> usize {
        (**self).start_of(file)
    }

    fn held(&mut self, file: usize, offset: usize, want: usize) -> Held<'_> {
        (**self).held(file, offset, want)
    }

    fn open_fails(&mut self, file: usize) -> bool {
        (**self).open_fails(file)
    }
}

impl StreamSource for Box<dyn StreamSource> {
    fn take_error(&mut self) -> Option<std::io::Error> {
        (**self).take_error()
    }
}

/// The sources' bytes as read, from each one's first byte (a byte-order mark included: the model
/// matches it as jq's parser does).
pub(crate) struct MemorySources<S: AsRef<[(Option<usize>, Vec<u8>)]>> {
    sources: S,
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> MemorySources<S> {
    pub(crate) fn new(sources: S) -> Self {
        Self { sources }
    }
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> Source for MemorySources<S> {
    fn files(&self) -> usize {
        self.sources.as_ref().len()
    }

    fn start_of(&self, file: usize) -> usize {
        self.sources.as_ref()[..file]
            .iter()
            .map(|(_, raw)| raw.len())
            .sum()
    }

    fn held(&mut self, file: usize, offset: usize, _want: usize) -> Held<'_> {
        Held {
            bytes: &self.sources.as_ref()[file].1[offset..],
            to_end: true,
        }
    }
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> StreamSource for MemorySources<S> {}

/// Files and stdin read as the reader reaches them (#5498): what is held is the source being read,
/// with its buffer, and the bytes of the read in progress, not the input.
///
/// A source is opened when the session first asks for its bytes and dropped once it is read, so many
/// files hold one descriptor and one buffer. A read is handed over as soon as the bytes hold it (a
/// newline, or 4,095 bytes), so a stream that stops after a line (a pipe from a slow producer) has
/// handed over that line without waiting for the next one; whether it was the end of the source is
/// found by the next read, as `fgets` finds it.
pub(crate) struct ChunkedSources {
    openers: Vec<Option<Opener>>,
    /// The source open, by its index, and its reader until it has none left to give.
    current: Option<(usize, Option<Box<dyn std::io::BufRead>>)>,
    /// The bytes of `current` from its offset `base` on that the session has not read past.
    buf: Vec<u8>,
    base: usize,
    /// How much of `buf` is known to hold no newline.
    scanned: usize,
    error: Option<std::io::Error>,
    tail: Tail,
    /// The tail's last failure is a source of its own in jq's reader, so the last source that
    /// opened does not end the stream.
    tail_is_source: bool,
}

/// How many bytes before the session's offset [`ChunkedSources`] lets pile up before it drops them.
const CHUNKED_KEEP: usize = 32 * 1024;

impl ChunkedSources {
    /// `openers` in input order, each giving the reader of one source from its first byte.
    pub(crate) fn new(openers: Vec<Opener>) -> Self {
        Self {
            openers: openers.into_iter().map(Some).collect(),
            current: None,
            buf: Vec::new(),
            base: 0,
            scanned: 0,
            error: None,
            tail: Vec::new(),
            tail_is_source: false,
        }
    }

    /// Has `tail` run when the reader reaches the source past the last one (#6485).
    pub(crate) fn with_tail(mut self, tail: Tail, tail_is_source: bool) -> Self {
        self.tail = tail;
        self.tail_is_source = tail_is_source;
        self
    }

    fn fail(&mut self, error: std::io::Error) {
        self.error.get_or_insert(error);
    }

    /// Opens source `file`, when the session reaches it.
    fn open(&mut self, file: usize) {
        let opened = self.openers[file].take().map_or_else(
            || {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "a source opened twice",
                ))
            },
            |open| open(),
        );
        let reader = match opened {
            Ok(reader) => Some(reader),
            Err(e) => {
                // A source that opened when the files were checked and no longer does reads as
                // empty, with the error kept.
                self.fail(e);
                None
            }
        };
        self.current = Some((file, reader));
        self.buf.clear();
        self.base = 0;
        self.scanned = 0;
    }
}

impl Source for ChunkedSources {
    fn files(&self) -> usize {
        self.openers.len() + usize::from(self.tail_is_source)
    }

    /// Only read at the session's start, before any byte: the spans of a chunked read are not
    /// asked for.
    fn start_of(&self, _file: usize) -> usize {
        0
    }

    /// The tail's last failure, when it is a source of its own: the file named last, which did
    /// not open (#6004). jq names it from its failed open on, at line 0, and never closes it, so
    /// what the reader returns at the end of the stream (the fault a token left open across the
    /// files ends in, the end of input) is placed there (#8114). Files that failed before the last
    /// are no sources here: they are said as the next source opens.
    fn open_fails(&mut self, file: usize) -> bool {
        let fails = self.tail_is_source && file == self.openers.len();
        if fails {
            self.report_tail();
        }
        fails
    }

    fn held(&mut self, file: usize, offset: usize, want: usize) -> Held<'_> {
        if file >= self.openers.len() {
            // Not asked for a last file that did not open ([`Self::open_fails`]); read as empty.
            self.report_tail();
            return Held {
                bytes: &[],
                to_end: true,
            };
        }
        if self.current.as_ref().map(|(at, _)| *at) != Some(file) {
            self.open(file);
        }
        debug_assert!(offset >= self.base, "the session reads forward");
        if offset - self.base >= CHUNKED_KEEP {
            let drop = offset - self.base;
            self.buf.drain(..drop);
            self.base = offset;
            self.scanned = self.scanned.saturating_sub(drop);
        }
        let from = offset - self.base;
        self.scanned = self.scanned.max(from);
        loop {
            let held = self.buf.len() - from;
            let Some((_, Some(reader))) = self.current.as_mut() else {
                break;
            };
            if held >= want {
                break;
            }
            // `fgets` stops at a newline: the read is held once one is.
            let unscanned = &self.buf[self.scanned..];
            if unscanned.contains(&b'\n') {
                break;
            }
            self.scanned = self.buf.len();
            let filled = match reader.fill_buf() {
                Ok([]) => None,
                Ok(available) => {
                    self.buf.extend_from_slice(available);
                    Some(Ok(available.len()))
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => Some(Err(e)),
            };
            match filled {
                Some(Ok(taken)) => reader.consume(taken),
                // The end of the source, or an error that ends it where it fell: dropped now, so
                // that a run over many files holds one descriptor.
                None => {
                    if let Some((_, open)) = self.current.as_mut() {
                        *open = None;
                    }
                }
                Some(Err(e)) => {
                    if let Some((_, open)) = self.current.as_mut() {
                        *open = None;
                    }
                    self.fail(e);
                }
            }
        }
        let to_end = matches!(self.current, Some((_, None)));
        Held {
            bytes: &self.buf[from..],
            to_end,
        }
    }
}

impl ChunkedSources {
    /// What a missing last file says, said when the reader reaches it.
    fn report_tail(&mut self) {
        for report in self.tail.drain(..) {
            report();
        }
    }
}

impl StreamSource for ChunkedSources {
    fn take_error(&mut self) -> Option<std::io::Error> {
        self.error.take()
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

/// How jq's reader ended, known once [`Reader::next_yielded`] has returned `None`.
pub(crate) struct ReadEnd {
    /// How many of the values jq's `--slurp` loop puts in its array: the values before the call
    /// that returned it, all of them when no loop ran.
    pub(crate) inside: usize,
    /// Where jq stood when it closed the array: a source index and a line count.
    pub(crate) slurp_at: (usize, usize),
    /// The line count of the last source when the `input` that finds the end of the stream finds it
    /// with that file still open (the call that read the last buffer had nothing to return), so that
    /// jq's input still names a line there; `None` when an earlier call returned a value from the
    /// last buffer and the read after it closed the file (`<unknown>`).
    pub(crate) open_at_end: Option<usize>,
    /// The index among the values of the first parse error jq turned into an input, if any.
    #[cfg(test)]
    pub(crate) first_error: Option<usize>,
}

/// The streaming parser the [`Reader`] runs: jq's, whose path and values [`OwnedPath`] builds.
type StreamParser<'a> = JvParser<'a, Events<OwnedPath>>;

/// jq's reader over `S`, handing out the inputs one at a time: each [`Reader::next_yielded`] runs the
/// model one read on when it has nothing left of the last, so what it holds is the parser's state,
/// the source's, and one read's answers, not the values it has yielded.
pub(crate) struct Reader<S: StreamSource> {
    source: S,
    session: StreamSession<OwnedPath>,
    /// The answers of the last read not handed out yet.
    pending: std::collections::VecDeque<Yielded>,
    /// The end of input was returned, or the parser is stuck on `Malformed BOM`.
    done: bool,
    /// How many values have been yielded, handed out or not.
    yielded: usize,
    inside: Option<usize>,
    slurp_at: (usize, usize),
    open_at_end: Option<usize>,
    /// The last file a position named, which a [`CLOSED`] location keeps as its source.
    last_file: usize,
    #[cfg(test)]
    first_error: Option<usize>,
}

impl<S: AsRef<[(Option<usize>, Vec<u8>)]>> Reader<MemorySources<S>> {
    /// The reader over sources already read.
    pub(crate) fn new(sources: S) -> Self {
        Self::from_source(MemorySources::new(sources))
    }
}

impl<S: StreamSource> Reader<S> {
    /// The plain reader over `source`: `--stream`, or `--stream-errors`.
    pub(crate) fn from_source(source: S) -> Self {
        Self::from_source_in(source, ReadMode { seq: false })
    }

    /// The reader over `source` in `mode`: [`from_source`](Self::from_source), or under `--seq`
    /// the streaming parser in its record-sequence mode (#8114), read one read at a time as the
    /// plain reader is.
    pub(crate) fn from_source_in(source: S, mode: ReadMode) -> Self {
        Self::reading(source, mode, None)
    }

    /// The reader over `source` in `mode`, running jq's `--slurp` loop first when `slurp` is given.
    fn reading(source: S, mode: ReadMode, slurp: Option<Slurp>) -> Self {
        let mut session =
            StreamSession::resume(ReaderState::start(mode), &source, &JQ_READER, mode);
        if let Some(slurp) = slurp {
            session = session.with_slurp(slurp);
        }
        Self {
            source,
            session,
            pending: std::collections::VecDeque::new(),
            done: false,
            yielded: 0,
            inside: None,
            slurp_at: (0, 0),
            open_at_end: None,
            last_file: 0,
            #[cfg(test)]
            first_error: None,
        }
    }

    /// The next input and the `(source index, lines read)` jq's reader stood at when it yielded
    /// it ([`CLOSED`] for the lines of one yielded after jq closed its input), or `None` once
    /// jq's reader has nothing left.
    #[cfg(test)]
    pub(crate) fn next(&mut self) -> Option<(OwnedValue, (usize, usize))> {
        self.next_yielded().map(|y| (y.value, y.location))
    }

    /// The next input, with whether it is a parse error.
    #[inline]
    pub(crate) fn next_yielded(&mut self) -> Option<Yielded> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Some(item);
            }
            if self.done {
                return None;
            }
            self.step();
        }
    }

    /// One read of the model, its answers made inputs.
    fn step(&mut self) {
        let Self {
            source,
            session,
            pending,
            done,
            yielded,
            inside,
            slurp_at,
            open_at_end,
            last_file,
            ..
        } = self;
        #[cfg(test)]
        let first_error = &mut self.first_error;
        let stop = session.step_read(source, &mut |answer, parser| {
            let (item, at) = match answer {
                Answer::Read(read) => (read.item, read.at),
                Answer::Slurped(at) => {
                    *inside = Some(*yielded);
                    *slurp_at = location(at, last_file);
                    return;
                }
            };
            let location = location(at, last_file);
            let yielded_now = match item {
                Item::Value(event) => Yielded {
                    value: event_value(event, parser),
                    location,
                    error: None,
                    raised: false,
                },
                Item::Fault(fault) if fault.place == FaultPlace::Bom => {
                    // #7603: a mark that breaks off makes `jv_parser_next` return `Malformed BOM`
                    // before it scans, on this call and every later one, so jq reads nothing more.
                    // It is raised under `--stream-errors` too, not made an event, and the reader
                    // ends with it: a caller that asks again gets it again ([`Yielded::raised`]).
                    *done = true;
                    Yielded {
                        value: OwnedValue::Null,
                        location,
                        error: Some(fault.message()),
                        raised: true,
                    }
                }
                Item::Fault(fault) => {
                    #[cfg(test)]
                    first_error.get_or_insert(*yielded);
                    // `make_error` with `JV_PARSE_STREAM_ERRORS`: the message and the path the
                    // parser stood at.
                    let message = fault.message();
                    let path = parser.sink_mut().take_path();
                    Yielded {
                        value: OwnedValue::Array(ArrayVec::from_array([
                            OwnedValue::String(message.clone().into()),
                            path,
                        ])),
                        location,
                        error: Some(message),
                        raised: false,
                    }
                }
                Item::End => {
                    *open_at_end = at
                        .file
                        .map(|_| crate::cli::jq_runner::line_seed() + at.line);
                    *done = true;
                    return;
                }
            };
            *yielded += 1;
            pending.push_back(yielded_now);
        });
        match stop {
            None => {}
            // A broken mark: its fault was the answer, and is every later one.
            Some(Stop::Stuck) => *done = true,
            // The sources hold every read, and a step of one read looks for no sync point.
            Some(Stop::Short | Stop::Synced) => {
                debug_assert!(false, "a stream source holds its reads");
                *done = true;
            }
        }
    }

    /// The read error that ended a source early, if one did (see [`StreamSource::take_error`]).
    pub(crate) fn take_error(&mut self) -> Option<std::io::Error> {
        self.source.take_error()
    }

    /// How the read ended. Meaningful once [`next_yielded`](Self::next_yielded) has returned `None`.
    pub(crate) fn end(&self) -> ReadEnd {
        ReadEnd {
            inside: self.inside.unwrap_or(self.yielded),
            slurp_at: self.slurp_at,
            open_at_end: self.open_at_end,
            #[cfg(test)]
            first_error: self.first_error,
        }
    }
}

/// The `(source, lines)` location of an input returned at `at`: [`CLOSED`] once jq's input names no
/// file. `last_file` is the last file one named, which a closed location keeps as its source.
#[inline]
fn location(at: Position, last_file: &mut usize) -> (usize, usize) {
    match at.file {
        Some(file) => {
            *last_file = file;
            (file, crate::cli::jq_runner::line_seed() + at.line)
        }
        None => (*last_file, CLOSED),
    }
}

/// The event `[path, leaf]` or `[path]` the parser has just handed back, built from what its sink
/// holds for it.
#[inline]
fn event_value(event: Event, parser: &mut StreamParser<'_>) -> OwnedValue {
    // The close of a container whose last element this leaf is comes from the next call, with the
    // same path: it keeps it.
    let keep_path = parser.close_pending();
    let sink = parser.sink_mut();
    let path = if keep_path {
        sink.out_path.clone()
    } else {
        sink.take_path()
    };
    let leaf = match event.leaf {
        None => return OwnedValue::Array(ArrayVec::from_array([path])),
        Some(Leaf::String(_) | Leaf::Scalar(_)) => sink.out_leaf.take().unwrap_or(OwnedValue::Null),
        Some(Leaf::EmptyArray) => OwnedValue::array_from(Vec::new()),
        Some(Leaf::EmptyObject) => OwnedValue::object(),
    };
    OwnedValue::Array(ArrayVec::from_array([path, leaf]))
}

/// The depth from which the events of a path share it ([`OwnedPath::path_value`], #7567). Below it a
/// path is copied per event: the copy is short, and the records of an ordinary stream (a few levels
/// deep) pay nothing for the share.
const SHARE_PATH_FROM: usize = 64;

/// The streaming parser's [`PathSink`] for the program's inputs: `p->path` as the values each event's
/// path is made of, the scalar in `p->next` as the value it spells, and the event being built.
pub(crate) struct OwnedPath {
    /// `p->path`: a number inside an array, a string inside an object once its key is known, `null`
    /// inside an object whose key is not read yet.
    path: Vec<OwnedValue>,
    /// The path as an array value its events share, kept once the path is [`SHARE_PATH_FROM`]
    /// deep (#7567), as jq's events share `p->path`: each event of a deep path takes a window on
    /// it ([`OwnedPath::path_value`]), so the closes of a document nested `n` deep cost `O(n)` in
    /// all, where a copy of the path per event cost `O(n^2)`.
    shared_path: Option<ArrayVec>,
    /// How many leading elements of `shared_path` are known to be `path`'s, the last one aside:
    /// set when the share is built and lowered by a pop, and never by a push or a write.
    shared_valid: usize,
    /// The value of `p->next`.
    next: Option<OwnedValue>,
    /// The path of the event or fault being built (`jv_copy(p->path)`).
    out_path: OwnedValue,
    /// The leaf of the event being built, moved out of `p->next`.
    out_leaf: Option<OwnedValue>,
}

impl Default for OwnedPath {
    fn default() -> Self {
        Self {
            path: Vec::new(),
            shared_path: None,
            shared_valid: 0,
            next: None,
            out_path: OwnedValue::Null,
            out_leaf: None,
        }
    }
}

impl OwnedPath {
    /// The path of the event or fault being built, taken.
    #[inline]
    fn take_path(&mut self) -> OwnedValue {
        core::mem::replace(&mut self.out_path, OwnedValue::Null)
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

    /// [`OwnedPath::path_value`] from [`SHARE_PATH_FROM`] deep: out of line, so the shallow paths of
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

    /// [`PathSink::pop`]'s work on the share, out of line for the same reason as
    /// [`OwnedPath::shared_path_value`].
    #[inline(never)]
    fn pop_shared_path(&mut self) {
        if self.path.len() < SHARE_PATH_FROM {
            self.shared_path = None;
        } else if self.shared_path.is_some() {
            self.shared_valid = self.shared_valid.min(self.path.len() - 1);
        }
    }
}

impl PathSink for OwnedPath {
    #[inline(always)]
    fn is_empty(&self) -> bool {
        self.path.is_empty()
    }

    #[inline(always)]
    fn top(&self) -> Option<Top> {
        self.path.last().map(|step| match step {
            OwnedValue::Int(_) | OwnedValue::Float(_) => Top::Index,
            OwnedValue::String(_) => Top::Key,
            _ => Top::Null,
        })
    }

    #[inline(always)]
    fn push_index(&mut self) {
        self.path.push(OwnedValue::Int(0));
    }

    #[inline(always)]
    fn push_null(&mut self) {
        self.path.push(OwnedValue::Null);
    }

    #[inline(always)]
    fn set_key(&mut self) {
        if let (Some(mut key), Some(slot)) = (self.next.take(), self.path.last_mut()) {
            // Every event under this key carries it in its path: shared, each one takes a
            // refcount rather than a copy (#7260), as each takes a reference to the one key in jq.
            if let OwnedValue::String(text) = &mut key {
                text.promote();
            }
            *slot = key;
        }
    }

    #[inline(always)]
    fn next_index(&mut self) {
        if let Some(OwnedValue::Int(index)) = self.path.last_mut() {
            *index += 1;
        }
    }

    #[inline(always)]
    fn set_null(&mut self) {
        if let Some(slot) = self.path.last_mut() {
            *slot = OwnedValue::Null;
        }
    }

    /// Drops the path's last element. The share then vouches for the elements before the new last
    /// one only ([`OwnedPath::path_value`]), and is dropped once the path is shallower than it is
    /// kept for.
    #[inline(always)]
    fn pop(&mut self) {
        self.path.pop();
        // The share exists only from `SHARE_PATH_FROM` deep, so a shallower pop asks the length
        // it already has, and not the share.
        if self.path.len() + 1 >= SHARE_PATH_FROM {
            self.pop_shared_path();
        }
    }

    fn clear(&mut self) {
        self.path.clear();
        self.shared_path = None;
        self.next = None;
    }

    #[inline(always)]
    fn value(&mut self, kind: Kind, raw: &[u8]) {
        self.next = Some(match kind {
            Kind::Number => fast_number(raw),
            Kind::String => string_value(raw),
            Kind::Literal => match raw.first() {
                Some(b't') => OwnedValue::Bool(true),
                Some(b'f') => OwnedValue::Bool(false),
                _ => OwnedValue::Null,
            },
            // The streaming parser hands no container to `value`.
            Kind::Other => OwnedValue::Null,
        });
    }

    #[inline(always)]
    fn snapshot(&mut self, leaf: bool) {
        self.out_path = self.path_value();
        if leaf {
            self.out_leaf = self.next.take();
        }
    }
}

/// The string whose bytes between its quotes are `raw`, which jq's parser has already checked
/// (`found_string`): a string with no escape and valid UTF-8 is its own bytes, so it needs neither
/// the checked document parser nor a quoted copy to hand it (#5498); the rest is decoded by the
/// document parser, an invalid byte made U+FFFD as jq's `jv_string_sized` makes it.
#[inline]
fn string_value(raw: &[u8]) -> OwnedValue {
    if !raw.contains(&b'\\') {
        if let Ok(text) = core::str::from_utf8(raw) {
            return OwnedValue::string(text);
        }
    } else if let Ok(decoded) = succinctly::json::light::decode_json_string_escapes(raw) {
        return OwnedValue::String(decoded.into());
    }
    let mut quoted = Vec::with_capacity(raw.len() + 2);
    quoted.push(b'"');
    quoted.extend_from_slice(raw);
    quoted.push(b'"');
    materialize(&quoted)
}

/// Whether the stream `sources` make opens with part of a UTF-8 byte-order mark and then departs
/// from it (`EF` then `1`, or `EF BB` in one source and `1` in the next), which `jv_parser_next`
/// answers with `Malformed BOM` before it scans a byte, on every call (#7603): the model's first
/// answer over them. A stream that ends inside the mark is not one: it is empty input (#7454).
pub(crate) fn opens_with_malformed_bom(sources: &[(Option<usize>, Vec<u8>)]) -> bool {
    Reader::new(sources)
        .next_yielded()
        .is_some_and(|first| first.raised)
}

/// Read `sources` (each source's bytes as read) the way `jq --stream-errors` does.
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
/// after its array are the close it still held and the end of input's report.
const SLURP_TAIL: usize = 8;

/// [`read`] for `--slurp`, which puts every value in one array and so needs the location of only the
/// values after it (when `locations_from` is past `inside`, they were not all kept: see
/// [`StreamErrorsRead::locations_from`] and read again with [`read_whole_slurp`]) and of the first
/// parse error (#5498). A location is 16 bytes a value, and a stream of events has one per event.
///
/// With `stop_at_fault` (plain `--stream`) a fault is raised, not an input: the read ends at the
/// first one, whose message is [`StreamErrorsRead::first_fault`], as `--slurp` without
/// `--stream-errors` raises it and prints nothing else.
///
/// jq's slurp loop reads to the close ([`slurp`]): `failed_tail` is its exception.
pub(crate) fn read_for_slurp(
    sources: &[(Option<usize>, Vec<u8>)],
    stop_at_fault: bool,
    failed_tail: bool,
) -> StreamErrorsRead {
    read_keeping(
        Reader::reading(
            MemorySources::new(sources),
            ReadMode { seq: false },
            Some(slurp(!stop_at_fault, failed_tail)),
        ),
        SLURP_TAIL,
        stop_at_fault,
    )
}

/// [`read_for_slurp`] under `--stream-errors` (or a `--stream` read that met no fault), keeping every
/// location: for the read a slurp with more values after its array than [`SLURP_TAIL`] takes again.
pub(crate) fn read_whole_slurp(
    sources: &[(Option<usize>, Vec<u8>)],
    failed_tail: bool,
) -> StreamErrorsRead {
    read_keeping(
        Reader::reading(
            MemorySources::new(sources),
            ReadMode { seq: false },
            Some(slurp(true, failed_tail)),
        ),
        usize::MAX,
        false,
    )
}

/// How jq's `--slurp` loop reads the stream (#7523, #7807): to the close, the profile's listed
/// exception ([`Slurp::reads_to_close`]).
///
/// jq 1.7.1's slurp loop closed its array at the call that read the buffer that met the end of the
/// last file, so what that call's parser still held came out after the array, from a call of its
/// own: the closing event of a container that ends the text (#7523), and the fault of a text that
/// ends in one when the last byte completed a value (`2"`, `1[`, and `[1,` under `--stream`), which
/// printed the array and then the error. jq 1.8.2 reads the empty read after it before it closes the
/// array (jqlang/jq#3279, commit 4e3088f, "Fix `--slurp --stream` when input has no trailing newline
/// character"), so that call is the array's last: a value it yields is in the array, and a fault it
/// meets is met before the array closes, which `-s` then never prints (`-n -s` raises it from the
/// first `input`, before the array). `succinctly jq` follows 1.8.2 on every route that slurps: this
/// reader for `--stream -s`, `--stream-errors -s` and `--seq --stream -s`, and the documents' route,
/// which prints no array once it meets a fault (`slurp_documents` and the slurp branch of
/// `read_inputs` in `jq_runner`).
///
/// The exception is `failed_tail`, a list that ends in a file that did not open or in a directory:
/// the failed read is the last read in both releases. `faults_are_values` is `--stream-errors`,
/// whose faults go in the array.
fn slurp(faults_are_values: bool, failed_tail: bool) -> Slurp {
    // #7523, #7807: the slurp reads to the close, as jq 1.8.2's does. There is no code for jq 1.7.1's
    // slurp loop over a list that ends in a file that opened, so the profile may not ask for it.
    const _: () = assert!(JQ_READER.stream_slurp_reads_to_close);
    Slurp {
        faults_are_values,
        reads_to_close: !failed_tail,
    }
}

/// What `reader` yields, as [`read`] reports it, keeping the location of the last `keep` values
/// only, and stopping at the first parse error if asked to.
fn read_keeping<S: StreamSource>(
    mut reader: Reader<S>,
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
    /// See [`ReadEnd::open_at_end`].
    pub(crate) open_at_end: Option<usize>,
}

/// Read `sources` (each source's bytes as read) the way `jq --seq --stream` does, or `--seq
/// --stream-errors` when `errors_are_events` (#6115).
///
/// `-s` reads to the close ([`slurp`]), unless the list ends in a file that failed (`failed_tail`).
/// Without it the reads are jq 1.7.1's, but that `--seq` reads every record (#7718), the profile's
/// listed exception.
///
/// A record's events come out as the bytes that complete them are read, so a record cut short
/// still yields the events before the cut, and the cut is a warning: `jq: ignoring parse error`.
pub(crate) fn read_seq(
    sources: &[(Option<usize>, Vec<u8>)],
    slurp_them: bool,
    errors_are_events: bool,
    failed_tail: bool,
) -> SeqRead {
    let mut reader = Reader::reading(
        MemorySources::new(sources),
        ReadMode { seq: true },
        slurp_them.then(|| slurp(errors_are_events, failed_tail)),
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
    if !slurp_them {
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
    // `-s` returns its array from the call that ends its loop: what comes after is an input of its
    // own.
    let inside = events.partition_point(|(at, _, _)| *at < end.inside);
    let after = events.split_off(inside);
    let array = OwnedValue::array_from(events.into_iter().map(|(_, value, _)| value).collect());
    let mut values = vec![array];
    let mut locations = vec![end.slurp_at];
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
/// it (a fault at the end of the stream) comes out in order after it.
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
/// jq's slurp loop reads to the close ([`slurp`]): `failed_tail` is its exception.
pub(crate) fn read_for_deferred_slurp(
    sources: &[(Option<usize>, Vec<u8>)],
    failed_tail: bool,
) -> DeferredSlurp {
    let mut reader = Reader::reading(
        MemorySources::new(sources),
        ReadMode { seq: false },
        Some(slurp(false, failed_tail)),
    );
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
    crate::util::sort::sort_slice_by_key(&mut after, |(at, _)| *at);
    DeferredSlurp {
        array: events,
        slurp_at: end.slurp_at,
        before,
        after: after.into_iter().map(|(_, item)| item).collect(),
    }
}

/// The number a token spells, read as the document path reads it but without that path's index
/// build and re-parse (#5498): the literal keeps its spelling, so `1.0`, `1e2` and `-0` print as
/// they were written. A token `from_number_bytes` cannot read (it answers `null`, which no number
/// is) goes to [`materialize`], which decides what it is.
#[inline]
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
    use crate::cli::jq_seq_reader::number_is_valid;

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

    fn observe<S: StreamSource>(mut reader: Reader<S>) -> Observed {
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
        let read_len = JQ_READER.read_len;
        let first = sources.held(0, 0, read_len);
        assert!(first.bytes.starts_with(b"[1]\n") && !first.to_end);
        assert_eq!(
            reads.get(),
            1,
            "the buffer was filled once, and no read looked past the line"
        );
        let second = sources.held(0, 4, read_len);
        assert!(second.bytes.starts_with(b"[2]\n") && !second.to_end);
        assert_eq!(reads.get(), 1, "the second line was in the buffer");
        // The end of the source is found by the read that finds it.
        let end = sources.held(0, 8, read_len);
        assert_eq!((end.bytes.is_empty(), end.to_end), (true, true));
        assert_eq!(reads.get(), 2);
        // And the reader over it hands out every event.
        let counter = std::rc::Rc::new(std::cell::Cell::new(0));
        let opener: Opener = Box::new(move || {
            Ok(Box::new(std::io::BufReader::new(Counting {
                data: b"[1]\n[2]\n".to_vec(),
                pos: 0,
                reads: counter,
            })))
        });
        let mut reader = Reader::from_source(ChunkedSources::new(vec![opener]));
        let mut events = Vec::new();
        while let Some((value, _)) = reader.next() {
            events.push(value.to_json());
        }
        assert_eq!(events, ["[[0],1]", "[[0]]", "[[0],2]", "[[0]]"]);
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
        assert_eq!(full.inside, slurp.inside);
        // The array is returned by the call that reads to the close, the last file still named.
        assert_eq!(slurp.slurp_at, (0, 40));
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

    /// #7523, #7807: the slurp loop reads to the close, as jq 1.8.2's does, so the close a last
    /// `]` leaves pending is in the array; jq 1.7.1's loop, which a list that ends in a file that
    /// failed keeps, closed the array at the read that met the end, leaving the close after it.
    #[test]
    fn the_slurp_array_closes_at_the_call_that_reads_to_the_close() {
        let one = |text: &[u8], failed_tail| {
            let read = read_for_slurp(&[(None, text.to_vec())], false, failed_tail);
            (read.values.len(), read.inside)
        };
        assert_eq!(one(b"[1,2]", false), (3, 3));
        assert_eq!(one(b"[1,2]", true), (3, 2));
        // A final newline: the close is handed out by a call before the read that meets the end.
        assert_eq!(one(b"[1,2]\n", false), (3, 3));
        assert_eq!(one(b"[1,2]\n", true), (3, 3));
        // Without a slurp loop every value is inside.
        let read = read_one(b"[1,2]");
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

    /// #7260, #7987: the reader runs the model one read at a time, so it holds no more than one
    /// read's events, and every event still comes out, in order, where it did.
    #[test]
    fn a_reader_holds_one_read_of_events_7260() {
        let line = format!(
            "[{}]\n",
            (0..400)
                .map(|i| format!("{{\"k\":{i}}}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(line.len() < 4095, "one read");
        let lines = line.repeat(3);
        let sources = vec![(Some(0), lines.into_bytes())];
        let mut reader = Reader::new(&sources);
        let mut got = Vec::new();
        while let Some((value, at)) = reader.next() {
            assert!(
                reader.pending.len() <= 801,
                "{} pending",
                reader.pending.len()
            );
            got.push((value.to_json(), at));
        }
        // What `jq -c --stream .` prints for the line, every event at the line it ends.
        let mut expected = Vec::new();
        for n in 1..=3 {
            expected.extend(
                (0..400)
                    .flat_map(|i| [format!(r#"[[{i},"k"],{i}]"#), format!(r#"[[{i},"k"]]"#)])
                    .map(|event| (event, (0, n))),
            );
            expected.push(("[[399]]".to_string(), (0, n)));
        }
        assert_eq!(got, expected);
    }

    /// #5498: a reader that has handed out one input has read the sources that completed it and
    /// no more, and holds none of the values after it.
    #[test]
    fn a_reader_feeds_the_parser_only_as_far_as_the_input_asked_for() {
        let lines: String = (0..5000).map(|i| format!("[{i}]\n")).collect();
        let sources = vec![(Some(0), lines.into_bytes())];
        let total = sources[0].1.len();
        let mut reader = Reader::new(&sources);
        let (first, _) = reader.next().expect("a first input");
        assert_eq!(first.to_json(), "[[0],0]");
        let (_, read) = reader.session.stands();
        assert!(read < 64, "{read} of {total} bytes read");
        // `[0]` completed two events (the leaf and the close); the second waits in the queue.
        assert_eq!(reader.pending.len(), 1);
        assert_eq!(reader.next().expect("the close").0.to_json(), "[[0]]");
        assert!(reader.session.stands().1 < 64);
        // Reading on to the end hands out every event and then nothing.
        let mut count = 2;
        while reader.next().is_some() {
            count += 1;
        }
        assert_eq!(count, 10_000);
        assert!(reader.next().is_none(), "a finished reader stays finished");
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

    /// #7987 step 9b: this reader, the routes' own, against the vendored jq 1.7.1 C reader over
    /// generated streams, from the case file `reader_model`'s
    /// `the_streaming_parser_reads_as_jq_1_7_1s_own_7987` reads (`STREAM_ORACLE=cases.jsonl`,
    /// `STREAM_ORACLE_SEQ=1` for `--seq`, `STREAM_ORACLE_ERRORS=1` for `--stream-errors`,
    /// `STREAM_ORACLE_CHUNKED=1` for files read as they are reached, #8114): every input with its
    /// `input_filename` and `input_line_number`, as the materializer builds it. It prints a census
    /// and fails on a case that differs outside E2's NUL, #7522's NaN payload and, under `--seq`,
    /// #7718's reading of every record.
    #[test]
    #[ignore = "reads a case file written by the vendored C reader; set STREAM_ORACLE"]
    fn the_reader_reads_as_jq_1_7_1s_own_7987() {
        let Some(path) = std::env::var_os("STREAM_ORACLE") else {
            return;
        };
        let seq = std::env::var_os("STREAM_ORACLE_SEQ").is_some();
        let errors = std::env::var_os("STREAM_ORACLE_ERRORS").is_some();
        let chunked = std::env::var_os("STREAM_ORACLE_CHUNKED").is_some();
        let text = std::fs::read_to_string(path).expect("the case file");
        let (mut same, mut differ, mut nul, mut payload, mut seq_rs) = (0, 0, 0, 0, 0);
        let mut items = 0;
        let mut shown = 0;
        for line in text.lines() {
            let case: serde_json::Value = serde_json::from_str(line).expect("a case");
            let files: Vec<Vec<u8>> = case["files"]
                .as_array()
                .expect("files")
                .iter()
                .map(|hex| {
                    let hex = hex.as_str().expect("hex").as_bytes();
                    hex.chunks(2)
                        .map(|pair| {
                            u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
                        })
                        .collect()
                })
                .collect();
            let want: Vec<String> = case["items"]
                .as_array()
                .expect("items")
                .iter()
                .map(|item| {
                    let item = item.as_array().expect("an item");
                    let file = item[2]
                        .as_str()
                        .map_or_else(|| "null".to_string(), str::to_string);
                    format!(
                        "{} {} {} {}",
                        item[0].as_str().unwrap(),
                        item[1].as_str().unwrap(),
                        file,
                        item[3]
                    )
                })
                .collect();
            let sources: Vec<(Option<usize>, Vec<u8>)> = files
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, f)| (Some(i), f))
                .collect();
            // #8114: `STREAM_ORACLE_CHUNKED=1` reads the files as the routes that read one read at a
            // time do (`--seq --stream` among them), through `ChunkedSources`.
            let source: Box<dyn StreamSource> = if chunked {
                let openers: Vec<Opener> = files
                    .iter()
                    .cloned()
                    .map(|file| -> Opener {
                        Box::new(move || {
                            Ok(Box::new(std::io::Cursor::new(file)) as Box<dyn std::io::BufRead>)
                        })
                    })
                    .collect();
                Box::new(ChunkedSources::new(openers))
            } else {
                Box::new(MemorySources::new(sources.clone()))
            };
            let mut reader = Reader::from_source_in(source, ReadMode { seq });
            let mut got: Vec<String> = Vec::new();
            while got.len() < 3000 {
                let Some(input) = reader.next_yielded() else {
                    break;
                };
                let (kind, text) = match input.error {
                    Some(message) if !errors || input.raised => ("E", message),
                    _ => ("V", input.value.to_json()),
                };
                let (file, line) = match input.location {
                    (_, CLOSED) => (String::from("null"), 0),
                    (file, line) => (format!("f{file}"), line),
                };
                let row = format!("{kind} {text} {file} {line}");
                if input.raised {
                    // `Malformed BOM` is every later answer too.
                    while got.len() < want.len().max(1) {
                        got.push(row.clone());
                    }
                    break;
                }
                got.push(row);
            }
            items += want.len();
            let stream: Vec<u8> = files.concat();
            if got == want {
                same += 1;
            } else if stream.contains(&0) {
                nul += 1;
            } else if stream
                .windows(4)
                .any(|w| w[..3] == *b"nan" && w[3].is_ascii_digit())
            {
                payload += 1;
            } else if seq {
                // #7718: jq 1.7.1 stops at an RS in its last buffer; the profile reads every record.
                seq_rs += 1;
            } else {
                differ += 1;
                if shown < 8 {
                    shown += 1;
                    let at = got.iter().zip(&want).take_while(|(a, b)| a == b).count();
                    eprintln!(
                        "case {:?}\n  first difference at {at}: reader {:?} / jq {:?}",
                        files
                            .iter()
                            .map(|f| String::from_utf8_lossy(f).into_owned())
                            .collect::<Vec<_>>(),
                        got.get(at),
                        want.get(at)
                    );
                }
            }
        }
        eprintln!(
            "same {same}, differ {differ}, with a NUL (E2) {nul}, with a NaN payload (#7522) \
             {payload}, --seq otherwise (#7718) {seq_rs}, jq items {items}"
        );
        assert_eq!(differ, 0);
    }
}
