//! `--seq` through ADR-0033's reader model, as its waiting-for-RS mode (#7987, step 8).
//!
//! A `--seq` route that reads a window at a time certifies the records that are RFC 7464's own
//! framing (`RS value LF`, [`crate::cli::jq_seq_reader::PlainRecords`]) and hands them to the
//! semi-index with each RS read as a space. Anything else (a record that is not that framing, bytes
//! before the stream's first RS, a mark, a NUL, invalid UTF-8, a record too long to wait for) is a
//! trigger: the route enters jq 1.7.1's reader in its `--seq` mode at the last sync point before it,
//! feeds it the bytes as read one `fgets` read at a time ([`SeqRegion`]), and takes its values and its
//! faults (each a `jq: ignoring parse error: ...` line) up to each sync point at a line start, where
//! the window can end; it hands back to the plain records at the first such point that opens one.
//!
//! **The sync point under `--seq`**, as captured from jq 1.7.1's own parser (the vendored
//! `jq-reader-oracle/vendor/jq-1.7.1/src/jv_parse.c` with the oracle's sync-point patch applied to it,
//! over 9,000 generated `--seq` streams, 72,606 sync points, each resumed by a fresh parser seeded
//! with its state and each giving the rest of the run exactly): the start of a read, with no token,
//! no container and no value the parser has not returned, not at the end of input, in `NORMAL` or
//! waiting for an RS. Its state is the line, the column, the mark's progress, the wait and the
//! whitespace flag. The wait is live (seeding it flipped changed the rest of most runs) and holds
//! exactly while no RS has reached the parser (jq 1.7.1's `strlen` cut of a read with a NUL can hide
//! one, which E2 does not reproduce; a malformed mark resets it on every call). The whitespace flag
//! is dead there: seeding it flipped changed no run.
//!
//! So at a line start after a record the state is a closed form of the route's line and offset
//! counters ([`ReaderState::at_seq_line_start`]); past faults too, since a `--seq` parser keeps the
//! rest of the read after one. Where the model last stopped, the route keeps its [`ReaderState`];
//! and across the files of a list it carries the parser's ([`ReaderState::at_file_front`]).

use super::reader_model::{Item, Read, ReadMode, ReaderState, Session, Source, Stop};
use crate::cli::jq_reader_profile::JQ_READER;
use crate::cli::jq_seq_reader::ignored_parse_error;

/// The model's mode on these routes.
pub(super) const SEQ: ReadMode = ReadMode { seq: true };

/// How many faults a region holds before it hands them out at a sync point inside a line (each is a
/// line of text): a line that warns once a byte goes out a piece at a time, not whole.
pub(super) const MAX_REGION_FAULTS: usize = 1 << 12;

/// Where a [`SeqRegion`] stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RegionStop {
    /// At a sync point: the offset in the file, as read, the reader stands at.
    Synced(usize),
    /// Before a read whose bytes the source does not hold: in this file, or at the front of the
    /// next one (the file is read to its end).
    Short,
    /// The model reported the end of input.
    End,
}

/// What the model read of a region and the route has not handed out yet.
pub(super) struct HandOut {
    /// The values, as spans relative to the bytes handed out.
    pub values: Vec<(usize, usize)>,
    /// The faults, each with where it was met relative to the bytes handed out (their length for
    /// one met at the end of input), as the line jq prints.
    pub notes: Vec<(usize, String)>,
}

/// jq's `--seq` reader over one file of a windowed route, from a sync point on: a [`Session`] kept
/// across the route's reads, with what it read and the route has not handed out.
pub(super) struct SeqRegion {
    session: Session,
    /// Where the bytes the route has not handed out start, in the file as read: a sync point.
    from: usize,
    values: Vec<(usize, usize)>,
    faults: Vec<(usize, String)>,
    reads: Vec<Read>,
    ended: bool,
}

impl SeqRegion {
    /// The reader of `state`, which stands at offset `at` of the file `source` holds.
    pub(super) fn enter(state: ReaderState, at: usize, source: &impl Source) -> Self {
        Self {
            session: Session::resume(state, source, &JQ_READER, SEQ),
            from: at,
            values: Vec::new(),
            faults: Vec::new(),
            reads: Vec::new(),
            ended: false,
        }
    }

    /// Reads on to the next sync point ([`Session::step`]), keeping what it returns.
    // `reads` is drained, not consumed: the buffer is the next step's.
    #[allow(clippy::iter_with_drain)]
    pub(super) fn step(&mut self, source: &mut impl Source) -> RegionStop {
        let stop = self.session.step(source, &mut self.reads);
        for read in self.reads.drain(..) {
            match read.item {
                Item::Value(span) => self.values.push((span.start, span.end)),
                Item::Fault(fault) => self
                    .faults
                    .push((fault.offset, ignored_parse_error(&fault.message()))),
                Item::End => self.ended = true,
            }
        }
        if self.ended {
            return RegionStop::End;
        }
        match stop {
            Stop::Synced => RegionStop::Synced(self.session.stands().1),
            // Under `--seq` a malformed mark resets the parser at every call instead of sticking.
            Stop::Short | Stop::Stuck => RegionStop::Short,
        }
    }

    /// The reader's state, at a sync point.
    pub(super) fn state(&self) -> Option<ReaderState> {
        self.session.state()
    }

    /// The reader's state when this region has yielded nothing (no values, no faults, not ended)
    /// and stands at a sync point inside an open file waiting for the stream's first RS with the
    /// byte-order mark already decided.
    pub(super) fn clean_waiting_for_rs(&self) -> Option<ReaderState> {
        if self.ended || !self.values.is_empty() || !self.faults.is_empty() {
            return None;
        }
        let state = self.session.state()?;
        let waiting = state.parser.waiting_for_rs
            && state.parser.bom == succinctly::jq::jv_parse::BOM_DONE
            && !state.parser.eof
            && state.input.is_some_and(|file| !file.eof);
        waiting.then_some(state)
    }

    /// Where the reader stands: the open file and how far it has read it, or the next file's front.
    pub(super) fn stands(&self) -> (usize, usize) {
        self.session.stands()
    }

    /// Where the bytes not handed out start, in the file as read.
    pub(super) fn from(&self) -> usize {
        self.from
    }

    /// How many faults wait to be handed out.
    pub(super) fn faults(&self) -> usize {
        self.faults.len()
    }

    /// The values not handed out that end by `to`, in the file as read.
    pub(super) fn values_before(&self, to: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.values
            .iter()
            .copied()
            .take_while(move |&(_, end)| end <= to)
    }

    /// Hands out what the region read before `to` (an offset in the file as read, a sync point the
    /// region stopped at, or the end of the input): `text` is the file's bytes from [`Self::from`] to
    /// there, and every byte of it no value holds is read as a space but a line break, as an RS is
    /// read between plain records, so the semi-index finds the model's values with only white space
    /// around them, and every line and offset is where it was.
    pub(super) fn hand_out(&mut self, text: &mut [u8], to: usize) -> HandOut {
        let from = self.from;
        debug_assert_eq!(text.len(), to - from);
        let taken = self.values.partition_point(|&(_, end)| end <= to);
        let values: Vec<(usize, usize)> = self
            .values
            .drain(..taken)
            .map(|(start, end)| (start - from, end - from))
            .collect();
        let met = if self.ended {
            self.faults.len()
        } else {
            self.faults.partition_point(|&(at, _)| at < to)
        };
        let notes = self
            .faults
            .drain(..met)
            .map(|(at, line)| (at.saturating_sub(from).min(text.len()), line))
            .collect();
        let mut at = 0;
        for &(start, end) in &values {
            blank_between_values(&mut text[at..start]);
            at = end;
        }
        blank_between_values(&mut text[at..]);
        self.from = to;
        HandOut { values, notes }
    }
}

/// Reads every byte that is not a line break as a space: bytes of a `--seq` stream that jq's reader
/// made no value of.
fn blank_between_values(bytes: &mut [u8]) {
    for b in bytes {
        if *b != b'\n' {
            *b = b' ';
        }
    }
}

/// The whole-stream `--seq` read through the model (#7987, step 10a): what
/// [`walk_stream_collecting_at`](crate::cli::jq_seq_reader::walk_stream_collecting_at) answers for a
/// stream read whole (a file under the windowed route's 16 KiB, a pipe that ends within its first
/// 512 KiB, several files under 1 MiB in all, `-s`, and a `-n` main loop over any of them), from jq
/// 1.7.1's reader in its `--seq` mode over the sources as read, a mark included. Every value with
/// the place it was returned at, every fault with how many values came before it and where it was
/// met (`emit` has the line jq prints and the offset of the byte, or
/// [`AT_EOF`](crate::cli::jq_seq_reader::AT_EOF) for the end of input), and `collect_faults` keeps
/// the faults for `input` to raise. A last file that did not open is one more source, an empty one,
/// as jq's reader asks it for more before it is at its end (`unopened_tail`).
///
/// Under `-s` (`slurp`) the session runs jq 1.7.1's `--slurp` loop: the values are the array's, the
/// faults before it are said as they are met, the array's position is where the loop returned it,
/// and what the reader meets after it (the end-of-input check of a value the last byte completed,
/// #3003) is [`SeqStreamWalk::after_array`], not said here.
///
/// It holds the values' spans and one read's answers: the warnings go out as they are read.
pub(super) fn walk_whole(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
    collect_faults: bool,
    unopened_tail: bool,
    emit: &mut dyn FnMut(&str, usize),
) -> crate::cli::jq_seq_reader::SeqStreamWalk {
    use super::reader_model::{Answer, Slurp};
    use crate::cli::jq_seq_reader::{seeded_line_base, SeqFault, SeqStreamWalk, AT_EOF};
    use succinctly::jq::jv_parse::{FaultPlace, Span};
    #[cfg(test)]
    WHOLE_WALKS.with(|n| n.set(n.get() + 1));
    let mut sources: Vec<&[u8]> = raw_bytes.iter().map(|(_, raw)| raw.as_slice()).collect();
    if unopened_tail {
        sources.push(&[]);
    }
    let mut whole = super::reader_model::Whole::new(&sources);
    let mut session: Session = Session::resume(ReaderState::start(SEQ), &whole, &JQ_READER, SEQ);
    if slurp {
        session = session.with_slurp(Slurp {
            faults_are_values: false,
            reads_to_close: false,
        });
    }
    // #7260: a resumed stream stands that many line breaks into the stream it resumes (the old gate's
    // hand-on, which the model's routes never make: 0 here).
    let base = seeded_line_base();
    // A place past the sources that opened (the empty source of a last file that did not open) is
    // the last of them, at the line it ended on, as the old walk placed it.
    let last = raw_bytes.len().saturating_sub(1);
    let place = |at: super::reader_model::Position| match at.file {
        Some(file) if file < raw_bytes.len() => (file, base + at.line),
        _ => (last, base + at.line),
    };
    let mut values = Vec::new();
    let mut locations = Vec::new();
    let mut faults = Vec::new();
    let mut after_array = Vec::new();
    // Under `-s`, where the loop returned the array, once it has.
    let mut slurped: Option<bool> = None;
    let mut ended = false;
    while !ended {
        let stop = session.step_read(&mut whole, &mut |answer: Answer<Span>, _| {
            let read = match answer {
                Answer::Read(read) => read,
                Answer::Slurped(at) => {
                    slurped = Some(at.file.is_none());
                    return;
                }
            };
            match read.item {
                Item::Value(span) => {
                    // After the array a `--seq` stream holds no value: the loop returns it at the
                    // end of the input.
                    debug_assert!(slurped.is_none(), "no value after the slurped array");
                    values.push((span.start, span.end));
                    if !slurp {
                        locations.push(place(read.at));
                    }
                }
                Item::Fault(fault) => {
                    let body = fault.message();
                    let (source, line) = place(read.at);
                    let recorded = SeqFault {
                        body,
                        values_before: values.len(),
                        source,
                        line,
                        position_lost: read.at.file.is_none(),
                    };
                    if slurped.is_some() {
                        after_array.push(recorded);
                        return;
                    }
                    let at = if fault.place == FaultPlace::Eof {
                        AT_EOF
                    } else {
                        fault.offset
                    };
                    emit(&ignored_parse_error(&recorded.body), at);
                    if collect_faults {
                        faults.push(recorded);
                    }
                }
                Item::End => ended = true,
            }
        });
        // Over whole sources every read is held; under `--seq` a broken mark resets the parser on
        // every call, so it is never stuck.
        debug_assert!(stop.is_none());
        if stop.is_some() {
            break;
        }
    }
    if slurp {
        SeqStreamWalk::slurped(values, faults, slurped.unwrap_or(true), after_array)
    } else {
        SeqStreamWalk::placed(values, locations, faults)
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only: the [`walk_whole`]s made on this thread, as `jq_seq_reader::walks` counts the old
    /// reader's (#6620: a stream is walked once).
    static WHOLE_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test-only: how many [`walk_whole`]s this thread has made.
#[cfg(test)]
pub(super) fn whole_walks_made() -> usize {
    WHOLE_WALKS.with(std::cell::Cell::get)
}
