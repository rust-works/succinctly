//! `--seq` and `--stream` inputs: which reader walks them, and the inputs it yields.

use super::*;

/// Whether the faults of a `--seq` stream's reader are queued for `input`/`inputs` to raise
/// (#5640), where a plain run prints each as an ignored parse error before the program runs:
/// under `-n`, and without `-s` (#6137 for a program that reads `input`/`inputs`, #6147 for any
/// other). jq's `input` raises a fault it reads as an error, and its main loop prints one it pops as ignored and reads
/// on, so the records after a fault pair with the main loop as they do in jq. `-s` reads the whole
/// stream before the program runs, warning as it goes. Only a `--seq` stream read as JSON texts
/// has the reader: `-R` and `--input-dsv` take over from it. `--stream`/`--stream-errors` read it
/// with the streaming parser ([`seq_by_stream_reader`]) and take the same route: its faults
/// (`--stream`) wait in the queue as the record reader's do, and a failure is said by the read that
/// reaches the file (#6725).
pub(super) fn seq_faults_queued(args: &JqCommand, track_eof: bool) -> bool {
    args.seq
        && !args.raw_input
        && args.input_dsv.is_none()
        && (args.null_input || (track_eof && !args.slurp))
}

/// Whether a `--seq` run holds the reader's faults in the input queue whatever the program is: a
/// program with no `-n` and no `-s`, over a stream read as JSON texts. jq's main loop prints each
/// fault when it reaches it, after the values before it (#6147).
pub(super) fn seq_faults_by_queue(args: &JqCommand) -> bool {
    seq_faults_queued(args, true) && !args.null_input
}

/// The `--seq` reader's faults ([`crate::cli::jq_seq_reader::walk_stream_collecting`]) as the parse
/// errors the input queue holds, each with how many values come before it (#5640).
pub(super) fn seq_fault_errors_of(
    faults: Vec<crate::cli::jq_seq_reader::SeqFault>,
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
) -> Vec<(usize, TrailingParseError)> {
    faults
        .into_iter()
        .map(|fault| {
            let source = raw_bytes
                .get(fault.source)
                .and_then(|(index, _)| *index)
                .unwrap_or(0);
            (
                // `-s` reads the whole stream into one array, so every fault the reader
                // met is raised by a read before that array is handed over.
                if slurp { 0 } else { fault.values_before },
                TrailingParseError {
                    error: EvalError::new(fault.body),
                    source: if fault.position_lost {
                        NO_SOURCE
                    } else {
                        u32::try_from(source).unwrap_or(u32::MAX)
                    },
                    line: if fault.position_lost {
                        UNKNOWN_LINE
                    } else {
                        fault.line as u64
                    },
                    seq_warning: false,
                    as_parse_error: false,
                },
            )
        })
        .collect()
}

/// Whether `value` is the `--stream-errors` event of a parse error at the end of the text: the
/// `[message, path]` a path event (`[[...], leaf]`) is told from by its string first element.
pub(super) fn is_eof_fault_event(value: &OwnedValue) -> bool {
    value
        .as_array()
        .and_then(|event| event.first())
        .and_then(OwnedValue::as_str)
        .is_some_and(fault_is_at_eof)
}

/// Whether a plain `--stream` walk (#5498) is read by the stream reader through the input queue:
/// a program with no `-n` and no `-s`, over JSON documents. Under `-n` the program asks for its
/// inputs itself, and `-s` holds the whole array.
pub(super) fn stream_walk_by_reader(args: &JqCommand) -> bool {
    args.stream && !args.stream_errors && plain_walk_over_json(args)
}

/// Whether a plain `--stream-errors` walk is read by the stream reader through the input queue
/// (#7571), as a plain `--stream` walk is ([`stream_walk_by_reader`]): it held every event of the
/// input as an owned value before the program ran, about 34 times the input (350 MB for 9.7 MB of
/// NDJSON). Kept apart from [`stream_walk_by_reader`] because a fault is an event here, which the
/// main loop hands the program, where under `--stream` it prints as a parse error.
fn stream_errors_walk_by_reader(args: &JqCommand) -> bool {
    args.stream_errors && plain_walk_over_json(args)
}

/// Whether either plain walk is read by the stream reader ([`stream_walk_by_reader`],
/// [`stream_errors_walk_by_reader`]): the gate of the reader's seeding, its reading in chunks, and
/// the queue the main loop pops.
pub(super) fn walk_by_stream_reader(args: &JqCommand) -> bool {
    stream_walk_by_reader(args) || stream_errors_walk_by_reader(args)
}

/// The shape both plain stream walks share: no `-n`, no `-s`, JSON documents and not `--seq`.
fn plain_walk_over_json(args: &JqCommand) -> bool {
    !args.null_input && !args.slurp && args.input_dsv.is_none() && !args.raw_input && !args.seq
}

/// The source tag and line an input of the stream reader is placed at: `(source, line)` as the
/// reader gives it, with a closed input (`input_filename` is `null`, `input_line_number` is `0`)
/// and a source that never opened placed where the rest of the queue puts them.
pub(super) fn stream_location(
    sources: &[(Option<usize>, Vec<u8>)],
    (source, line): (usize, usize),
) -> (usize, usize) {
    if line == crate::cli::jq_stream_errors::CLOSED {
        (0, UNKNOWN_LINE as usize)
    } else {
        // `get` and not an index: a slurped array has a location even when no file opened
        // (`--stream -s` over only a missing file is `[]`, #6006).
        (sources.get(source).and_then(|raw| raw.0).unwrap_or(0), line)
    }
}

/// The walk of a `--seq` stream read whole: the reader model's in its `--seq` mode
/// ([`model_seq::walk_whole`], #7987 step 10a). `tail` is whether a last file did not open, and how
/// many opened.
pub(super) fn seq_whole_walk(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    args: &JqCommand,
    collect_faults: bool,
    (unopened_tail, opened): (bool, usize),
    emit: &mut dyn FnMut(&str, usize),
) -> crate::cli::jq_seq_reader::SeqStreamWalk {
    model_seq::walk_whole(
        raw_bytes,
        args.slurp,
        collect_faults,
        unopened_tail && !seq_tail_pushed(raw_bytes, opened),
        emit,
    )
}

/// Whether `raw_bytes` already ends in the empty source of a last file that did not open (#6584),
/// which the `--seq` readers read as one more source: the model's walk is not given a second.
fn seq_tail_pushed(raw_bytes: &[(Option<usize>, Vec<u8>)], opened: usize) -> bool {
    raw_bytes
        .last()
        .is_some_and(|(tag, raw)| raw.is_empty() && *tag == Some(opened))
}

/// Whether `--seq` is read by the streaming parser in its record-sequence mode (#6115): with
/// `--stream` or `--stream-errors`, and not under `-R` or `--input-dsv`, which take over the input.
/// One definition for the read in `get_inputs` and for the main loop that warns about its faults.
pub(super) fn seq_by_stream_reader(args: &JqCommand) -> bool {
    args.seq && !args.raw_input && args.input_dsv.is_none() && (args.stream || args.stream_errors)
}

/// Whether `args` slurp a `--seq` stream with `--stream-errors` (#6773): the stream reader's fault is
/// an event of the stream, met at the read of the last file that failed, so a failed file in the
/// middle of the list is a source of the read (`failed_as_sources`). `--seq -s --stream` is not:
/// its fault is a warning, placed by [`seq_slurp_places_failures`] (#6764).
pub(super) fn seq_slurp_by_stream_errors(args: &JqCommand) -> bool {
    seq_by_stream_reader(args) && args.slurp && args.stream_errors
}

/// Whether a `--seq -s` read reports its open failures among the reader's warnings (#6589), as
/// jq's reader reaches each file: a stream read as JSON texts by the record reader, outside `-n`
/// (where the program's `input` reads the stream). jq's main loop reads the whole slurp in its
/// first call, and stops at the first warning it meets once a file has failed to open: the array
/// is then lost, and nothing after that warning is read or reported.
pub(super) fn seq_slurp_places_failures(args: &JqCommand) -> bool {
    args.seq
        && args.slurp
        && !args.null_input
        && !args.raw_input
        && args.input_dsv.is_none()
        && !seq_by_stream_reader(args)
}

/// Whether a `--seq -s -n` read leaves its open failures to the reads of the program's `input`
/// (#6599), as [`defer_open_failures`] does for the non-slurp queue (#6475): the same stream as
/// [`seq_slurp_places_failures`] reads, under `-n`. `--seq --stream` under `-n` defers its failures
/// the same way, from its own branch of `read_inputs` (#6676).
pub(super) fn seq_slurp_defers_failures(args: &JqCommand) -> bool {
    args.seq
        && args.slurp
        && args.null_input
        && !args.raw_input
        && args.input_dsv.is_none()
        && !seq_by_stream_reader(args)
}

/// Whether a `--seq --stream -s` run reports its open failures among the stream reader's warnings
/// (#6676), as [`seq_slurp_places_failures`] does for the record reader: jq's main loop reads the
/// whole slurp in its first call, before the program runs, whether or not the program reads `input`,
/// and a warning met once a file has failed to open stops it with the array lost. A file is opened,
/// and a failure said, when the reader gets to it, so a warning met before it leaves the array, and
/// the end of the stream counts a directory given last. What the program's `input` reads comes after
/// all of that: the events and the one fault the slurp's last call left behind the array, then the
/// end of the stream.
pub(super) fn seq_stream_slurp_places_failures(args: &JqCommand) -> bool {
    seq_by_stream_reader(args) && !args.stream_errors && args.slurp && !args.null_input
}

/// Reports the held open failures of [`seq_slurp_places_failures`] that sit before the opened
/// source `source` (`usize::MAX` for the end of the stream), and answers whether any failure has
/// been reported by now, so that a warning met there stops jq's main loop.
pub(super) fn report_held_open_failures(
    held: &mut std::collections::VecDeque<(usize, InputFileOpenError)>,
    source: usize,
    open_failed: &mut bool,
) -> bool {
    while held.front().is_some_and(|&(at, _)| at <= source) {
        if let Some((_, failure)) = held.pop_front() {
            report_unopenable_input(&failure, open_failed);
        }
    }
    *open_failed
}

/// Whether a `--seq` slurp has no array to print (#6481): jq's main loop reads no further once a
/// file has failed to open, and a stream that holds a fault has the fault, not the array, in its
/// last call, so with a file that did not open the warning is all there is and the run exits 2.
/// `seq_slurp` says the run is one that reads the stream whole, `faulted` that it holds a fault.
/// One definition for the two routes that read a `--seq` stream. The record reader's plain `-s`
/// route places each failure among its warnings instead, and so knows where the loop stopped
/// ([`seq_slurp_places_failures`], #6589).
pub(super) fn slurped_array_lost(seq_slurp: bool, any_open_failure: bool, faulted: bool) -> bool {
    seq_slurp && any_open_failure && faulted
}

/// Whether `--stream -s` (#5498) is read by the stream reader: the array holds the events, and the
/// first fault is the parse error jq raises.
pub(super) fn stream_slurp_by_reader(args: &JqCommand) -> bool {
    args.stream
        && !args.stream_errors
        && args.slurp
        && args.input_dsv.is_none()
        && !args.raw_input
        && !args.seq
}

/// A `--seq` stream's records, converted as the program reads them (#6500).
///
/// The walk of [`crate::cli::jq_seq_reader`] has already found every record's bytes, its place, and the
/// faults between the records, so nothing here is parsed again to decide anything: a record is
/// turned into its value when the queue asks for it, and the value is dropped once the program has
/// read it. The eager route built every record's value before the program ran, which held about
/// ten times the stream (1.1 GB at 100 MB) and spent 40% of the run before the first output.
pub(super) struct LazySeqInputs {
    /// The sources' bytes as one stream, which a record's range indexes.
    pub(super) combined: Vec<u8>,
    /// [`first_invalid_utf8`] of `combined`.
    pub(super) first_invalid: usize,
    /// Each record's `(start, end)` in `combined`.
    pub(super) ranges: Vec<(usize, usize)>,
    /// `(source tag, line)` of every record, as jq's reader stood when it yielded it, at 8 bytes a
    /// record below 2^32 lines (#7472).
    pub(super) places: jq::LineTable,
    /// The reader's faults, each with how many records come before it.
    pub(super) errors: std::iter::Peekable<std::vec::IntoIter<(usize, TrailingParseError)>>,
    /// The record [`LazySeqInputs::next`] reads next.
    pub(super) next: usize,
}

impl LazySeqInputs {
    /// The stream `sources` make, with the records the walk found in it (`ranges`, and each one's
    /// `(source index, line)` in `value_locations`) and the faults between them.
    pub(super) fn new(
        mut sources: Vec<(Option<usize>, Vec<u8>)>,
        ranges: Vec<(usize, usize)>,
        value_locations: &[(usize, usize)],
        errors: Vec<(usize, TrailingParseError)>,
    ) -> Self {
        debug_assert_eq!(value_locations.len(), ranges.len(), "one place per record");
        let places = value_locations
            .iter()
            .map(|&(source, line)| {
                (
                    u32::try_from(sources[source].0.unwrap_or(0)).unwrap_or(u32::MAX),
                    line as u64,
                )
            })
            .collect();
        // One source (stdin, or a single file) is the stream as it is; only a multi-file stream,
        // whose records can span a boundary, is copied into one buffer (as `build_seq_values`).
        let combined = if sources.len() == 1 {
            sources.pop().map(|(_, raw)| raw).unwrap_or_default()
        } else {
            let mut all = Vec::with_capacity(sources.iter().map(|(_, raw)| raw.len()).sum());
            for (_, raw) in &sources {
                all.extend_from_slice(raw);
            }
            all
        };
        Self {
            first_invalid: first_invalid_utf8(&combined),
            combined,
            ranges,
            places,
            errors: errors.into_iter().peekable(),
            next: 0,
        }
    }

    /// The next record or fault, or `None` once both are all out. A fault comes ahead of the record
    /// its count names, and the faults after the last record come last, as the queue the eager
    /// route builds orders them ([`LazyTail`] does the same for a lazy JSON stream).
    pub(super) fn next(&mut self) -> Option<jq::ProducedInput> {
        loop {
            let error_next = self
                .errors
                .peek()
                .is_some_and(|&(before, _)| before <= self.next || self.next >= self.ranges.len());
            if error_next {
                // As a plain error: jq's `try input catch .` catches a parse error like any
                // other, where the materializer's own error is tagged as an uncatchable decode
                // failure.
                return self.errors.next().map(|(_, t)| {
                    jq::ProducedInput::Error(EvalError::new(t.error.message), (t.source, t.line))
                });
            }
            let &(start, end) = self.ranges.get(self.next)?;
            let (source, line) = self.places.get(self.next)?;
            self.next += 1;
            // A record the checked materializer refuses is dropped, with its place.
            if let Some(value) = seq_record_value(&self.combined, self.first_invalid, start, end) {
                return Some(jq::ProducedInput::Document(value, source, line));
            }
        }
    }

    /// The producer the `input` queue pulls the stream from; `exhausted` is where its end is read.
    pub(super) fn into_producer(mut self, exhausted: Option<(u32, u64)>) -> jq::InputProducer {
        Box::new(move || self.next().unwrap_or(jq::ProducedInput::End(exhausted)))
    }
}

/// A source [`WalkedSeqInputs`] reads, with its tag: standard input (or the bytes a probe of it read),
/// with whether a read of it never waits; or a file named on the command line, opened when the walk
/// reaches it, as jq's reader opens each file only once it has used every byte of the one before.
pub(super) enum WalkedSeqSource {
    Reader(Box<dyn Read>, bool),
    File {
        path: PathBuf,
        /// Whether it is the last file named: jq's reader does not report a directory there (#6472).
        last: bool,
    },
}

/// The sources of a `--seq` stream the `input` queue reads, when it can be walked as it is read
/// (#7775): every file named is a regular file or a named pipe that `stat` finds and the run may read
/// ([`readable`]; no directory, no `-`, no `/dev/fd/N`, none of the run's own descriptors), or
/// standard input is a pipe, a socket or a terminal. Nothing is opened here: a file is opened when the
/// walk reaches it, as jq's reader opens it, so a run that stops early never touches the files after
/// the records it read, a named pipe among them. A regular file on standard input is read whole, as
/// before: a run that stops early leaves its descriptor at the end, where the whole read leaves it. A
/// path that is missing or will not open, `-s`, `--stream`, `--validate` and a program the main loop
/// alone reads keep the routes they had, but for a main loop that can halt over a pipe
/// ([`halting_seq_stdin`]). So does a file with no RS the windowed route read to its end and handed
/// on as where it ended (#7889): there are no bytes left to walk.
pub(super) fn walked_seq_sources(
    args: &JqCommand,
    track_eof: bool,
    files: &[PathBuf],
) -> Option<Vec<(Option<usize>, WalkedSeqSource)>> {
    if !args.seq
        || args.raw_input
        || args.input_dsv.is_some()
        || args.stream
        || args.stream_errors
        || args.slurp
        || args.validate
        || !track_eof
        // A program the main loop alone reads keeps its routes, but for one that can halt over
        // standard input (`halting_seq_stdin`): only `input` and `halt` stop early.
        || !(PROGRAM_READS_INPUTS.with(std::cell::Cell::get)
            || (files.is_empty() && PROGRAM_HALTS.with(std::cell::Cell::get)))
        || lazy_route_forced_off()
        || window::whole_file_forced()
    {
        return None;
    }
    if files.is_empty() {
        if crate::cli::stdin_access::unreadable() {
            return None;
        }
        if let Some(bytes) = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()) {
            if STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow().is_some()) {
                STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(bytes));
                return None;
            }
            let source = WalkedSeqSource::Reader(Box::new(std::io::Cursor::new(bytes)), true);
            return Some(vec![(None, source)]);
        }
        let source = WalkedSeqSource::Reader(Box::new(stdin_unless_regular()?), false);
        return Some(vec![(None, source)]);
    }
    let run = RunFiles::new();
    for path in files {
        if is_stdin_dash(path) || path.starts_with("/dev/fd/") {
            return None;
        }
        let meta = std::fs::metadata(path).ok()?;
        if !walked_seq_file_kind(&meta) || run.names(&meta) || !readable(path) {
            return None;
        }
    }
    Some(
        files
            .iter()
            .enumerate()
            .map(|(at, path)| {
                let source = WalkedSeqSource::File {
                    path: path.clone(),
                    last: at + 1 == files.len(),
                };
                (Some(at), source)
            })
            .collect(),
    )
}

/// Whether the run may read `path`, asked of `access(2)`, which opens nothing: a file that will not
/// open is the whole-file route's, which reports it where jq does (#6480, #7197). One that passes and
/// then will not open when the walk reaches it (it was replaced in between) is said as jq says it,
/// then, and the run exits 2.
pub(super) fn readable(path: &Path) -> bool {
    crate::cli::stdin_access::readable(path)
}

/// Whether a file `stat` describes so is one [`walked_seq_sources`] walks: a regular file or a named
/// pipe.
#[cfg(unix)]
fn walked_seq_file_kind(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    meta.is_file() || meta.file_type().is_fifo()
}

#[cfg(not(unix))]
fn walked_seq_file_kind(meta: &std::fs::Metadata) -> bool {
    meta.is_file()
}

/// Standard input as a file of its own (a duplicate of descriptor 0) when it is a pipe, a socket or a
/// terminal, which [`WalkedSeqInputs`] reads a `read` at a time (#7775). A regular file, a directory
/// and anything else keep the routes they had.
#[cfg(unix)]
fn stdin_unless_regular() -> Option<std::fs::File> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;
    let file = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    let kind = file.metadata().ok()?.file_type();
    (kind.is_fifo() || kind.is_socket() || kind.is_char_device()).then_some(file)
}

#[cfg(not(unix))]
fn stdin_unless_regular() -> Option<std::fs::File> {
    None
}

/// Whether a `--seq` main loop that can halt reads standard input that is not a regular file, with
/// no file named (#7775): [`walked_seq_sources`] then walks it as it is read, so the run answers at
/// the record it halts on, where the windowed pipe (#7164) and the probe of a clean stream (#5674)
/// read 4 MiB, or the whole pipe, first. A regular file keeps its routes, which stop at the window
/// the run halts in (#7262's gate, [`windowed_seq_file`]).
pub(super) fn halting_seq_stdin(args: &JqCommand) -> bool {
    args.seq
        && !args.null_input
        && !args.slurp
        && !args.validate
        && PROGRAM_HALTS.with(std::cell::Cell::get)
        && get_input_files(args).is_empty()
        && !lazy_route_forced_off()
        && !window::whole_file_forced()
        && !crate::cli::stdin_access::unreadable()
        && STDIN_PUSHBACK.with(|slot| slot.borrow().is_none())
        && stdin_unless_regular().is_some()
}

/// A `--seq` stream read and walked as the `input` queue asks for its records (#7775): the bytes of
/// each source are read a block at a time, and the reader model's walk
/// ([`model_seq_walk::ModelSeqWalk`], #7987 step 10a) walks them, so the records the program reads,
/// and the faults before them, are all that is read; and each record is taken out of the walk as it
/// is handed on, so what is held is what jq's reader holds, however long the stream.
pub(super) struct WalkedSeqInputs {
    pub(super) walk: Box<model_seq_walk::ModelSeqWalk>,
    /// The sources not yet read to their end, the one being read first.
    pub(super) sources: std::collections::VecDeque<(Option<usize>, WalkedSeqSource)>,
    /// The front source once it is open, with whether a read of it never waits.
    pub(super) reading: Option<(Box<dyn Read>, bool)>,
    /// How many bytes the next read asks for: a small first read, doubling to a window
    /// ([`window::window_bytes`]).
    pub(super) want: usize,
    /// Whether the end of every source has been read and the walk has finished.
    pub(super) ended: bool,
}

impl WalkedSeqInputs {
    pub(super) fn new(sources: Vec<(Option<usize>, WalkedSeqSource)>) -> Self {
        // ADR-0033 step 10a (#7987): the reader model reads the stream as it arrives.
        let walk = Box::new(model_seq_walk::ModelSeqWalk::new(sources.len()));
        Self {
            walk,
            sources: sources.into(),
            reading: None,
            want: 1 << 16,
            ended: false,
        }
    }

    /// Reads the next block of the stream into the walk and walks it, opening the next source when
    /// the one before has been read to its end.
    pub(super) fn read_more(&mut self) {
        loop {
            let Some((tag, source)) = self.sources.front_mut() else {
                self.walk.end();
                self.walk.advance();
                self.ended = true;
                return;
            };
            let tag = *tag;
            if self.reading.is_none() {
                self.walk.start_source(tag);
                let opened = match source {
                    WalkedSeqSource::Reader(reader, regular) => Ok((
                        std::mem::replace(reader, Box::new(std::io::empty())),
                        *regular,
                    )),
                    WalkedSeqSource::File { path, .. } => {
                        window::open_not_a_directory(path).map(|(file, meta)| {
                            let reader: Box<dyn Read> = Box::new(file);
                            (reader, meta.is_file())
                        })
                    }
                };
                match opened {
                    Ok(reading) => self.reading = Some(reading),
                    Err(error) => {
                        // It passed `access` and was replaced since ([`readable`]): jq's reader says
                        // so as it moves on to the next file, which is now, the file reads as no
                        // bytes, and the run exits 2.
                        if let WalkedSeqSource::File { path, last } = source {
                            InputFileOpenError::from_io(path, &error, *last).report();
                            LAZY_OPEN_FAILED.with(|seen| seen.set(true));
                        }
                        self.end_source();
                        continue;
                    }
                }
            }
            let Some((reader, regular)) = self.reading.as_mut() else {
                continue;
            };
            match self.walk.read_from(reader.as_mut(), self.want, *regular) {
                Ok(0) => {
                    self.end_source();
                    if self.sources.is_empty() {
                        continue;
                    }
                    self.walk.advance();
                    return;
                }
                Ok(_) => {}
                Err(error) => {
                    // A source that failed part-way ended there: jq reports it and exits 2 (#5498).
                    abort_if_out_of_memory(&error);
                    if tag.is_some() {
                        report_input_read_failure(&error);
                    } else {
                        note_stdin_read_failed();
                    }
                    self.end_source();
                    continue;
                }
            }
            self.want = (self.want * 2).min(window::window_bytes().max(1 << 16));
            self.walk.advance();
            return;
        }
    }

    /// The front source has been read to its end: its descriptor is given back now.
    pub(super) fn end_source(&mut self) {
        self.walk.end_source();
        self.sources.pop_front();
        self.reading = None;
    }

    /// The next record or fault, or `None` once both are out and the stream has ended. The order is
    /// [`LazySeqInputs::next`]'s.
    pub(super) fn next(&mut self) -> Option<jq::ProducedInput> {
        loop {
            if let Some(fault) = self.walk.peek_fault() {
                if fault.values_before <= self.walk.taken()
                    || (self.ended && !self.walk.has_value())
                {
                    let fault = self.walk.pop_fault()?;
                    let tag = self.tag_of(fault.source);
                    let (source, line) = if fault.position_lost {
                        (NO_SOURCE, UNKNOWN_LINE)
                    } else {
                        (tag, fault.line as u64)
                    };
                    return Some(jq::ProducedInput::Error(
                        EvalError::new(fault.body),
                        (source, line),
                    ));
                }
            }
            if let Some(((start, end), (source, line))) = self.walk.pop_value() {
                let tag = self.tag_of(source);
                let (data, base) = self.walk.window();
                let first_invalid = self.walk.utf8_up_to().saturating_sub(base);
                // A record the checked materializer refuses is dropped, with its place.
                if let Some(value) = seq_record_value(data, first_invalid, start - base, end - base)
                {
                    return Some(jq::ProducedInput::Document(value, tag, line as u64));
                }
                continue;
            }
            if self.ended {
                return None;
            }
            self.read_more();
        }
    }

    /// The tag the input queue names source `index` by, as [`LazySeqInputs::new`] gives it.
    fn tag_of(&self, index: usize) -> u32 {
        self.walk
            .sources()
            .get(index)
            .and_then(|&(tag, _)| tag)
            .map_or(0, |tag| u32::try_from(tag).unwrap_or(u32::MAX))
    }

    /// Where an `input` past the end of the stream stands (#6146, [`seq_eof_tail`]): the last
    /// source's newlines, or no position when the read that reached the end completed the last value.
    pub(super) fn exhausted(&self) -> Option<(u32, u64)> {
        // The model's end of input, where it was returned (#7987, step 10a).
        self.walk
            .exhausted()
            .map(|(source, line)| (self.tag_of(source), line as u64))
    }

    /// The producer the `input` queue pulls the stream from.
    pub(super) fn into_producer(mut self) -> jq::InputProducer {
        Box::new(move || {
            self.next()
                .unwrap_or_else(|| jq::ProducedInput::End(self.exhausted()))
        })
    }
}

/// `--stream` and `--stream-errors` inputs read as the program asks for them (#5498): jq's streaming parser over
/// the sources' bytes, and what its source indices mean.
pub(super) struct LazyStreamInputs {
    pub(super) reader:
        crate::cli::jq_stream_errors::Reader<Box<dyn crate::cli::jq_stream_errors::StreamSource>>,
    /// The file each source was read from, as `get_inputs` tags its values.
    pub(super) files: Vec<Option<usize>>,
    /// The tag of the last source, which the end of the stream names.
    pub(super) last_source: u32,
    /// Whether a parse error is raised by the read that reaches it, as under `--stream`, and not
    /// handed over as an input of its own, as under `--stream-errors`.
    pub(super) raise_errors: bool,
}

/// The producer the `input` queue pulls a [`LazyStreamInputs`] stream's inputs from: each read
/// feeds the parser the refills it takes to complete one more input, and the read after the
/// last settles the end of the stream where jq's reader stood (#5498).
pub(super) fn stream_reader_producer(lazy: LazyStreamInputs) -> jq::InputProducer {
    let LazyStreamInputs {
        mut reader,
        files,
        last_source,
        raise_errors,
    } = lazy;
    // #7126: jq says nothing of a standard input that fails when it is the only source (the run's exit
    // 2 is its whole report); a file that fails part-way is reported (#5498).
    let stdin_only = files.iter().all(Option::is_none);
    // #7603: `Malformed BOM` is what every later read returns too, since jq's parser never gets past
    // it; the reader ends with it, so it is kept for the reads after.
    let mut raised: Option<(String, (u32, u64))> = None;
    Box::new(move || {
        if let Some((message, at)) = &raised {
            return jq::ProducedInput::Error(EvalError::new(message.clone()), *at);
        }
        stream_reader_produce(
            &mut reader,
            &files,
            last_source,
            raise_errors,
            stdin_only,
            &mut raised,
        )
    })
}

/// One read of [`stream_reader_producer`]'s queue.
fn stream_reader_produce<S: crate::cli::jq_stream_errors::StreamSource>(
    reader: &mut crate::cli::jq_stream_errors::Reader<S>,
    files: &[Option<usize>],
    last_source: u32,
    raise_errors: bool,
    stdin_only: bool,
    raised: &mut Option<(String, (u32, u64))>,
) -> jq::ProducedInput {
    match reader.next_yielded() {
        Some(input) => {
            let (source, line) = input.location;
            // The same tags the whole read gave: a value yielded after jq closed its input has
            // no line, and the first source is tag 0 when it is stdin.
            let (tag, line) = if line == crate::cli::jq_stream_errors::CLOSED {
                (0, UNKNOWN_LINE)
            } else {
                (
                    u32::try_from(files[source].unwrap_or(0)).unwrap_or(u32::MAX),
                    line as u64,
                )
            };
            match input.error {
                Some(message) if input.raised => {
                    *raised = Some((message.clone(), (tag, line)));
                    jq::ProducedInput::Error(EvalError::new(message), (tag, line))
                }
                Some(message) if raise_errors => {
                    jq::ProducedInput::Error(EvalError::new(message), (tag, line))
                }
                _ => jq::ProducedInput::Document(input.value, tag, line),
            }
        }
        None => {
            // A source that failed part-way ended there: jq reports it and exits 2 (#5498).
            if let Some(error) = reader.take_error() {
                if stdin_only {
                    note_stdin_read_failed();
                } else {
                    report_input_read_failure(&error);
                }
            }
            jq::ProducedInput::End(
                reader
                    .end()
                    .open_at_end
                    .map(|lines| (last_source, lines as u64)),
            )
        }
    }
}

/// `--seq` input as the plain JSON stream it is when nothing about it is unusual (#5674).
///
/// A `--seq` stream is read by the materializing route: [`jq_seq_reader::walk_stream`] finds
/// each record, and each is indexed and converted to an owned value on its own, which costs a
/// query that touches the records 2.2x-2.9x of jq's time. A clean stream needs none of it:
/// with each RS byte (`0x1e`) turned into a space, the text is a plain JSON stream with every
/// offset and line where it was, and the lazy route reads that as it reads NDJSON.
///
/// "Clean" is decided by the same walk the materializing route runs, not a second reader: no
/// diagnostic, no deferred or lost position, one source, valid UTF-8, no byte-order mark, and
/// nothing between the walk's values but JSON whitespace -- so the lazy route finds the values
/// the walk found, and no others. Anything else gets its bytes back unchanged (stdin through
/// [`STDIN_PUSHBACK`], a file through [`SEQ_PREREAD`] or [`NAMED_PUSHBACK`]; only a run of several
/// sources, or with a source that did not open, reads its files again) and takes the route it always took.
pub(super) fn seq_plain_json_inputs(args: &JqCommand) -> Result<Option<PreparedInputs>> {
    SEQ_PREREAD.with(|slot| *slot.borrow_mut() = None);
    NAMED_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    let named = get_input_files(args);
    let from_stdin = named.is_empty();
    let (files, mut raws, failures) = if from_stdin {
        (named.clone(), vec![read_stdin_bytes()?], Vec::new())
    } else {
        read_input_files(&named, false, false)
    };
    // Stdin is one source that always opens, so a file list is all that can fail this.
    if raws.len() != 1 || !failures.is_empty() {
        // #7200: several sources that all opened were read for nothing, and a pipe or FIFO among them
        // cannot be read again; a run with a source that did not open reads its files its own way.
        if !from_stdin && failures.is_empty() {
            NAMED_PUSHBACK.with(|slot| *slot.borrow_mut() = Some((named, (files, raws, failures))));
        }
        return Ok(None);
    }
    let raw = raws.pop().unwrap_or_default();
    // #6620: a stream that is not clean is walked by the route that takes it next, with the faults
    // it queues; the walk made here to decide is handed on when that route would make the same one.
    let collect_faults = seq_faults_queued(args, true);
    match seq_stream_as_plain_json_with(raw, args.slurp, (!args.slurp).then_some(collect_faults)) {
        Ok(text) => Ok(Some((files, vec![text], failures))),
        Err((raw, walk)) => {
            let len = raw.len();
            let stdin_at = if from_stdin { raw.as_ptr() as usize } else { 0 };
            let mut prepared = None;
            if from_stdin {
                STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(raw));
            } else if walk.is_some() {
                prepared = Some((files, vec![raw], failures));
            } else {
                // #7200: no walk to hand on (a byte-order mark, invalid UTF-8, or a slurp), but the
                // bytes cannot always be read again: a pipe named `/dev/stdin` is empty the second
                // time and a FIFO's second open waits for a writer that has gone.
                NAMED_PUSHBACK.with(|slot| {
                    *slot.borrow_mut() = Some((named.clone(), (files, vec![raw], failures)));
                });
            }
            if let Some(walk) = walk {
                SEQ_PREREAD.with(|slot| {
                    *slot.borrow_mut() = Some(SeqPreread {
                        named,
                        len,
                        stdin_at,
                        prepared,
                        walk,
                        collect_faults,
                    });
                });
            }
            Ok(None)
        }
    }
}

/// The source a read of the input asks [`take_seq_preread`] about.
pub(super) enum PrereadSource<'a> {
    /// Standard input, whose bytes the read already has (from [`STDIN_PUSHBACK`]).
    Stdin(&'a [u8]),
    /// The files named on the command line.
    Files(&'a [PathBuf]),
}

/// What [`seq_plain_json_inputs`] read of the named `files` when it kept no walk (#7200), taken by the
/// read that would otherwise open them again. A pushback of other files is left alone.
pub(super) fn take_named_pushback(files: &[PathBuf]) -> Option<PreparedInputs> {
    NAMED_PUSHBACK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref()?.0 != files {
            return None;
        }
        slot.take().map(|(_, prepared)| prepared)
    })
}

/// What [`seq_plain_json_inputs`] read of `source` (#6620), taken by the read that would otherwise
/// read it again: a named source's files and bytes, when it kept them. The walk goes to `handed`,
/// which the route that walks a `--seq` stream asks for. A preread of another source is left
/// alone, and so is one of stdin that does not hold these very bytes.
pub(super) fn take_seq_preread(
    source: PrereadSource<'_>,
    handed: &mut Option<HandedWalk>,
) -> Option<PreparedInputs> {
    SEQ_PREREAD.with(|slot| {
        let mut slot = slot.borrow_mut();
        let preread = slot.as_ref()?;
        let ours = match source {
            PrereadSource::Stdin(bytes) => {
                preread.named.is_empty()
                    && preread.prepared.is_none()
                    && preread.len == bytes.len()
                    && preread.stdin_at == bytes.as_ptr() as usize
            }
            PrereadSource::Files(files) => preread.named == files && preread.prepared.is_some(),
        };
        if !ours {
            return None;
        }
        let preread = slot.take()?;
        *handed = Some(HandedWalk {
            walk: preread.walk,
            collect_faults: preread.collect_faults,
            len: preread.len,
        });
        preread.prepared
    })
}

/// [`seq_plain_json_inputs`]' decision over one source's bytes: the stream with its RS bytes
/// blanked when it is clean, the bytes as they were when it is not.
#[cfg(test)]
pub(super) fn seq_stream_as_plain_json(
    raw: Vec<u8>,
    slurp: bool,
) -> std::result::Result<Vec<u8>, Vec<u8>> {
    // The arguments `seq_plain_json_inputs` passes, so that the tests of the verdict run the
    // shipped walk.
    seq_stream_as_plain_json_with(raw, slurp, (!slurp).then_some(true)).map_err(|(raw, _)| raw)
}

/// What [`seq_stream_as_plain_json_with`] hands back for a stream that is not clean: its bytes, and
/// the walk that found it so when it made one (#6620).
pub(super) type NotPlain = (
    Vec<u8>,
    Option<Box<crate::cli::jq_seq_reader::SeqStreamWalk>>,
);

/// [`seq_stream_as_plain_json`], keeping the walk that decides when `keep_walk` says which faults
/// it should record (#6620): `Some(collect_faults)` for a stream that is not slurped, `None` to
/// walk for the verdict alone.
pub(super) fn seq_stream_as_plain_json_with(
    mut raw: Vec<u8>,
    slurp: bool,
    keep_walk: Option<bool>,
) -> std::result::Result<Vec<u8>, NotPlain> {
    // `0xEF` starts a byte-order mark, which jq's reader consumes (even a partial one).
    if raw.first() == Some(&0xEF) || std::str::from_utf8(&raw).is_err() {
        return Err((raw, None));
    }
    // #6501: a stream that is RFC 7464's own framing, every record `RS value LF` with the value one
    // RFC 8259 document, is clean without the walk: a one-way check, run at the validator's speed
    // instead of the walk's. Every other stream takes the walk, as before. `-s` keeps the depth
    // check the walk's answer is given below, since the array it wraps the values in is a level
    // more than the deepest value has.
    if seq_stream_is_plain_records(&raw, slurp, crate::cli::jq_seq_reader::PlainGuards::ALL) {
        for b in &mut raw {
            if *b == ASCII_RS {
                *b = b' ';
            }
        }
        return Ok(raw);
    }
    seq_stream_walked_as_plain_json_with(raw, slurp, keep_walk)
}

/// Whether [`seq_stream_as_plain_json`] may skip the walk for `raw` (#6501): the stream is RFC 7464's
/// own framing ([`crate::cli::jq_seq_reader::plain_record_sequence`]), and under `-s` also shallow
/// enough that the array the values are wrapped in stays under the nesting ceiling (#2847), which
/// the walk's answer is given the same bound. A function of its own so that the test holds exactly
/// this to the walk, with `guards` as the shipped [`crate::cli::jq_seq_reader::PlainGuards::ALL`] or one
/// dropped.
pub(super) fn seq_stream_is_plain_records(
    raw: &[u8],
    slurp: bool,
    guards: crate::cli::jq_seq_reader::PlainGuards,
) -> bool {
    crate::cli::jq_seq_reader::plain_record_sequence(raw, guards)
        && (!slurp || json_depth_at_most(raw, LAZY_JSON_MAX_DEPTH))
}

/// [`seq_stream_as_plain_json`]'s decision by the walk of jq's reader, for the streams
/// [`crate::cli::jq_seq_reader::plain_record_sequence`] does not vouch for.
#[cfg(test)]
pub(super) fn seq_stream_walked_as_plain_json(
    raw: Vec<u8>,
    slurp: bool,
) -> std::result::Result<Vec<u8>, Vec<u8>> {
    seq_stream_walked_as_plain_json_with(raw, slurp, (!slurp).then_some(true))
        .map_err(|(raw, _)| raw)
}

fn seq_stream_walked_as_plain_json_with(
    raw: Vec<u8>,
    slurp: bool,
    keep_walk: Option<bool>,
) -> std::result::Result<Vec<u8>, NotPlain> {
    let mut sources = vec![(None, raw)];
    let mut warned = false;
    let kept = keep_walk.is_some() && !slurp;
    // #7987 step 10a: the verdict is the reader model's walk, the one the route that reads the
    // stream whole makes (`model_seq::walk_whole`), so the walk handed on is that route's.
    let collect_faults = keep_walk.unwrap_or(false) && !slurp;
    let walk = model_seq::walk_whole(&sources, slurp, collect_faults, false, &mut |_, _| {
        warned = true;
    });
    // What is handed on is this whole walk, which is the one the reading route makes.
    let position_lost = walk.slurp_position_lost;
    let values = &walk.values[..];
    let Some((_, mut raw)) = sources.pop() else {
        return Err((Vec::new(), None)); // patchcov: coverage tolerate-line reason="unreachable: the one source pushed above"
    };
    // Every way out from here is a stream the walk found not clean, which the next route walks
    // again unless it is handed this walk.
    macro_rules! not_plain {
        ($raw:expr, $walk:expr) => {
            return Err(($raw, kept.then(|| Box::new($walk))))
        };
    }
    if warned || position_lost || values.is_empty() {
        not_plain!(raw, walk);
    }
    // `-s` wraps the values in one array, which is a level more than the deepest value has: a
    // stream near the nesting ceiling keeps the route that places that error (#2847).
    if slurp && !json_depth_at_most(&raw, LAZY_JSON_MAX_DEPTH) {
        not_plain!(raw, walk);
    }
    // Between values (and around them) only JSON whitespace or an RS byte may stand, and every RS
    // byte of the stream stands there: one inside a value would be a character of it.
    let separator = |&b: &u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | ASCII_RS);
    let gaps = (|| {
        let mut gaps = Vec::with_capacity(values.len() + 1);
        let mut at = 0;
        for &(start, end) in values {
            if start < at || end > raw.len() || !raw[at..start].iter().all(separator) {
                return None;
            }
            gaps.push((at, start));
            at = end;
        }
        if !raw[at..].iter().all(separator) {
            return None;
        }
        gaps.push((at, raw.len()));
        Some(gaps)
    })();
    let Some(gaps) = gaps else {
        not_plain!(raw, walk);
    };
    let in_gaps: usize = gaps
        .iter()
        .map(|&(from, to)| raw[from..to].iter().filter(|&&b| b == ASCII_RS).count())
        .sum();
    if raw.iter().filter(|&&b| b == ASCII_RS).count() != in_gaps {
        not_plain!(raw, walk); // patchcov: coverage tolerate-line reason="defensive: an RS inside a value makes the walk warn (a truncated record), which returns above; kept so a walk that stopped warning cannot leave an RS in a value the lazy route then reads"
    }
    for (from, to) in gaps {
        for b in &mut raw[from..to] {
            if *b == ASCII_RS {
                *b = b' ';
            }
        }
    }
    Ok(raw)
}
