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
            || Err(std::io::Error::other("a source opened twice")),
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
mod tests;
