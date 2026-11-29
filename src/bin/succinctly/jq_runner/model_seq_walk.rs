//! The `--seq` stream the `input` queue walks as it is read (#7775), through ADR-0033's reader model
//! (#7987, step 10a).
//!
//! [`ModelSeqWalk`] took the role of `jq_seq_reader`'s old byte-at-a-time walker (deleted in step
//! 10b) on the model: the bytes of each source are read a block at a time, and jq 1.7.1's reader in its `--seq`
//! mode ([`Session`]) reads them one `fgets` read at a time as they arrive, so a program that reads
//! its first records reads only the bytes they are in, as jq does. Every value, fault and place is
//! the model's, the end of the stream included, so the walk and the route that reads a stream whole
//! ([`super::model_seq::walk_whole`]) have one decider.
//!
//! It holds the bytes from the first one still needed on: the first value not yet taken, or the
//! start of the read the reader last stood at a sync point in front of (a value it has not finished
//! may have started anywhere after that), whichever is first. So a stream of any length is read in
//! the room of its longest record and a read or two, as the old walk was.

use super::model_seq::SEQ;
use super::reader_model::{Answer, Held, Item, Position, ReaderState, Session, Source, Stop};
use crate::cli::jq_reader_profile::JQ_READER;
use crate::cli::jq_seq_reader::SeqFault;
use std::collections::VecDeque;

/// The fewest bytes a [`ModelSeqWalk`] releases at once. The tests release a few bytes at a time, so
/// that their short streams are read through the release too.
const RELEASE_MIN: usize = if cfg!(test) { 16 } else { 1 << 16 };

/// A `--seq` stream read through the model as its bytes arrive.
pub(super) struct ModelSeqWalk {
    /// The stream's bytes from `base` on.
    data: Vec<u8>,
    base: usize,
    /// Each source's tag and where it starts in the stream.
    sources: Vec<(Option<usize>, usize)>,
    /// How many sources have been read to their end.
    ended: usize,
    /// How many sources the stream has.
    files: usize,
    session: Session,
    /// The values read and not yet taken, each with its place `(source, line)`, and the faults.
    values: VecDeque<((usize, usize), (usize, usize))>,
    faults: VecDeque<SeqFault>,
    /// How many values have been read, and taken.
    read: usize,
    taken: usize,
    /// Where the reader last stood at a sync point: nothing it has not finished starts before it.
    synced_at: usize,
    /// Where the end of input was returned, once it has been.
    end: Option<Position>,
    /// What a read that is not a regular file's is read into, zeroed once.
    scratch: Vec<u8>,
    /// How far the stream is known to be UTF-8, and its first byte that is not.
    valid_to: usize,
    first_invalid: Option<usize>,
}

/// What the session reads the held bytes through.
struct View<'w> {
    data: &'w [u8],
    base: usize,
    sources: &'w [(Option<usize>, usize)],
    ended: usize,
    files: usize,
}

impl Source for View<'_> {
    fn files(&self) -> usize {
        self.files
    }

    fn start_of(&self, file: usize) -> usize {
        self.sources
            .get(file)
            .map_or(self.base + self.data.len(), |&(_, start)| start)
    }

    fn held(&mut self, file: usize, offset: usize, _want: usize) -> Held<'_> {
        let Some(&(_, start)) = self.sources.get(file) else {
            // Not started yet: its bytes are not held.
            return Held {
                bytes: &[],
                to_end: false,
            };
        };
        let end = self
            .sources
            .get(file + 1)
            .map_or(self.base + self.data.len(), |&(_, next)| next);
        let from = start + offset;
        debug_assert!(from >= self.base, "a released byte is never read again");
        Held {
            bytes: &self.data[from - self.base..end - self.base],
            to_end: file < self.ended,
        }
    }
}

impl ModelSeqWalk {
    /// A walk of a stream of `files` sources (standard input is one).
    pub(super) fn new(files: usize) -> Self {
        let view = View {
            data: &[],
            base: 0,
            sources: &[],
            ended: 0,
            files,
        };
        Self {
            data: Vec::new(),
            base: 0,
            sources: Vec::new(),
            ended: 0,
            files,
            session: Session::resume(ReaderState::start(SEQ), &view, &JQ_READER, SEQ),
            values: VecDeque::new(),
            faults: VecDeque::new(),
            read: 0,
            taken: 0,
            synced_at: 0,
            end: None,
            scratch: Vec::new(),
            valid_to: 0,
            first_invalid: None,
        }
    }

    fn len(&self) -> usize {
        self.base + self.data.len()
    }

    /// The bytes still held, and the offset in the stream of the first of them.
    pub(super) fn window(&self) -> (&[u8], usize) {
        (&self.data, self.base)
    }

    /// Each source's tag and where it starts in the stream.
    pub(super) fn sources(&self) -> &[(Option<usize>, usize)] {
        &self.sources
    }

    /// The stream's first byte that is not UTF-8, or how far it is known to be UTF-8.
    pub(super) fn utf8_up_to(&self) -> usize {
        self.first_invalid.unwrap_or(self.valid_to)
    }

    /// Starts the next source, tagged `tag`; the one before has ended.
    pub(super) fn start_source(&mut self, tag: Option<usize>) {
        debug_assert_eq!(self.ended, self.sources.len());
        self.sources.push((tag, self.len()));
    }

    /// Reads at most `want` more bytes of the current source from `reader`; `Ok(0)` at its end. A
    /// `regular` source is read until `want` bytes or its end; any other with one `read`, so a
    /// record that has arrived is answered without waiting for more.
    pub(super) fn read_from(
        &mut self,
        reader: &mut dyn std::io::Read,
        want: usize,
        regular: bool,
    ) -> std::io::Result<usize> {
        use std::io::Read as _;
        let read = if regular {
            reader.take(want as u64).read_to_end(&mut self.data)
        } else {
            if self.scratch.len() < want {
                self.scratch.resize(want, 0);
            }
            let read = loop {
                match reader.read(&mut self.scratch[..want]) {
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    read => break read,
                }
            };
            if let Ok(read) = read {
                self.data.extend_from_slice(&self.scratch[..read]);
            }
            read
        };
        if read.is_ok() {
            self.check_utf8();
        }
        read
    }

    /// More bytes of the current source (the tests feed a walk in pieces).
    #[cfg(test)]
    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        self.check_utf8();
    }

    /// Extends what is known of the stream being UTF-8 past the bytes just read.
    fn check_utf8(&mut self) {
        if self.first_invalid.is_some() {
            return;
        }
        match std::str::from_utf8(&self.data[self.valid_to - self.base..]) {
            Ok(_) => self.valid_to = self.len(),
            Err(e) => match e.error_len() {
                Some(_) => self.first_invalid = Some(self.valid_to + e.valid_up_to()),
                None => self.valid_to += e.valid_up_to(),
            },
        }
    }

    /// The current source has no more bytes.
    pub(super) fn end_source(&mut self) {
        if self.ended < self.sources.len() {
            self.ended += 1;
        }
    }

    /// Every source has ended: a source never started (the stream has fewer than it was told) is
    /// one with no bytes.
    pub(super) fn end(&mut self) {
        self.end_source();
        while self.sources.len() < self.files {
            self.start_source(None);
            self.end_source();
        }
    }

    /// Reads every read the bytes held complete, through the model, then releases what is no
    /// longer needed.
    pub(super) fn advance(&mut self) {
        if self.end.is_some() {
            return;
        }
        let Self {
            data,
            base,
            sources,
            ended,
            files,
            session,
            values,
            faults,
            read,
            synced_at,
            end,
            ..
        } = self;
        let mut view = View {
            data,
            base: *base,
            sources,
            ended: *ended,
            files: *files,
        };
        let last = sources.len().saturating_sub(1);
        let place = |at: Position| (at.file.unwrap_or(last), at.line);
        loop {
            let stop = session.step_read(&mut view, &mut |answer, _| {
                let Answer::Read(answer) = answer else {
                    unreachable!("no slurp loop runs")
                };
                match answer.item {
                    Item::Value(span) => {
                        values.push_back(((span.start, span.end), place(answer.at)));
                        *read += 1;
                    }
                    Item::Fault(fault) => {
                        let (source, line) = place(answer.at);
                        faults.push_back(SeqFault {
                            body: fault.message(),
                            values_before: *read,
                            source,
                            line,
                            position_lost: answer.at.file.is_none(),
                        });
                    }
                    Item::End => *end = Some(answer.at),
                }
            });
            if session.state().is_some() {
                let (file, offset) = session.stands();
                *synced_at = view.start_of(file) + offset;
            }
            if end.is_some() || stop.is_some() {
                // `Short`: the next read's bytes have not arrived. Under `--seq` the reader is
                // never stuck on a mark.
                debug_assert!(end.is_some() || stop == Some(Stop::Short));
                break;
            }
        }
        self.release();
    }

    /// Drops the bytes before the first one still needed, a block at a time.
    fn release(&mut self) {
        let keep = self
            .values
            .front()
            .map_or(self.synced_at, |&((start, _), _)| start.min(self.synced_at));
        let drop = keep.saturating_sub(self.base);
        if drop >= RELEASE_MIN {
            self.data.drain(..drop);
            self.base += drop;
        }
    }

    /// The next fault not yet taken.
    pub(super) fn peek_fault(&self) -> Option<&SeqFault> {
        self.faults.front()
    }

    pub(super) fn pop_fault(&mut self) -> Option<SeqFault> {
        self.faults.pop_front()
    }

    /// The next value not yet taken, its span in the stream and its place.
    pub(super) fn pop_value(&mut self) -> Option<((usize, usize), (usize, usize))> {
        let value = self.values.pop_front()?;
        self.taken += 1;
        Some(value)
    }

    pub(super) fn has_value(&self) -> bool {
        !self.values.is_empty()
    }

    /// How many values have been taken.
    pub(super) fn taken(&self) -> usize {
        self.taken
    }

    /// Where an `input` past the end of the stream stands: the end of input's place, `None` when the
    /// input was closed there (the read that met the end completed the last value).
    pub(super) fn exhausted(&self) -> Option<(usize, usize)> {
        let at = self.end?;
        at.file.map(|file| (file, at.line))
    }
}

#[cfg(test)]
mod tests {
    use super::super::model_seq::walk_whole;
    use super::super::reader_model::Whole;
    use super::*;

    /// A small `--seq` stream of the pieces a reader edge is made of.
    fn stream(seed: u64) -> Vec<u8> {
        const PIECES: &[&[u8]] = &[
            b"\x1e1\n",
            b"\x1e[1,2]\n",
            b"\x1e{\"a\":\"b\"}\n",
            b"\x1e\"s\"\n",
            b"\x1e}x\n",
            b"\x1e[1,\n",
            b"\x1e\"abc\n",
            b"garbage\n",
            b"\x1e1\x1e2\n",
            b"\x1e\x00\n",
            b"\x1e\"\xff\"\n",
            b"\x1e\"a\x1eb\"\n",
            b"\n",
            b"\x1e",
            b"\x1e12",
            b" ",
            b"true",
            b"\xef\xbb",
            b"\xef\xbb\xbf",
            b"\x1e\"",
            b"\x1e{\"k\":\n[1]}\n",
        ];
        let mut state = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut next = move |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as usize) % n
        };
        let mut out = Vec::new();
        for _ in 0..next(12) {
            out.extend_from_slice(PIECES[next(PIECES.len())]);
            if next(8) == 0 {
                // A line longer than a read, so reads end inside it.
                out.extend(std::iter::repeat_n(b' ', 4090 + next(10)));
            }
        }
        out
    }

    /// The walk fed `sources` in pieces of `piece` bytes: its values with their places, its faults,
    /// and the end of input's place.
    #[allow(clippy::type_complexity)]
    fn walked(
        sources: &[Vec<u8>],
        piece: usize,
    ) -> (
        Vec<((usize, usize), (usize, usize))>,
        Vec<SeqFault>,
        Option<(usize, usize)>,
    ) {
        let mut walk = ModelSeqWalk::new(sources.len());
        let (mut values, mut faults) = (Vec::new(), Vec::new());
        for (i, source) in sources.iter().enumerate() {
            walk.start_source(Some(i));
            for chunk in source.chunks(piece.max(1)) {
                walk.push(chunk);
                walk.advance();
                values.extend(std::iter::from_fn(|| walk.pop_value()));
                faults.extend(std::iter::from_fn(|| walk.pop_fault()));
            }
            walk.end_source();
            walk.advance();
        }
        walk.end();
        walk.advance();
        values.extend(std::iter::from_fn(|| walk.pop_value()));
        faults.extend(std::iter::from_fn(|| walk.pop_fault()));
        (values, faults, walk.exhausted())
    }

    /// #7987 step 10a: the walk the `input` queue reads a `--seq` stream through as it arrives answers
    /// what the route that reads the stream whole answers, value for value and fault for fault, each
    /// in its place, and ends where the model reading the stream whole ends, however the bytes arrive
    /// (a byte at a time, in pieces that cut reads and records, or whole), over 1-3 files.
    #[test]
    fn the_walk_reads_what_the_whole_read_reads_7987() {
        for seed in 0..600u64 {
            let whole = stream(seed);
            let mut sources = vec![whole.clone()];
            if seed % 3 > 0 && whole.len() > 2 {
                let cut = (seed as usize * 7919) % whole.len();
                sources = vec![whole[..cut].to_vec(), whole[cut..].to_vec()];
                if seed % 3 == 2 {
                    sources.push(b"\x1e7\n".to_vec());
                }
            }
            let raw: Vec<(Option<usize>, Vec<u8>)> = sources
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, s)| (Some(i), s))
                .collect();
            let expect = walk_whole(&raw, false, true, false, &mut |_, _| {});
            let slices: Vec<&[u8]> = sources.iter().map(Vec::as_slice).collect();
            let mut session = {
                let whole = Whole::new(&slices);
                Session::resume(ReaderState::start(SEQ), &whole, &JQ_READER, SEQ)
            };
            let mut reads = Vec::new();
            let mut whole_source = Whole::new(&slices);
            let end = loop {
                session.step(&mut whole_source, &mut reads);
                if let Some(end) = reads.iter().find(|read| read.item == Item::End) {
                    break end.at.file.map(|file| (file, end.at.line));
                }
            };
            for piece in [1, 7, 300, 4096, usize::MAX] {
                let (values, faults, exhausted) = walked(&sources, piece);
                let spans: Vec<(usize, usize)> = values.iter().map(|&(span, _)| span).collect();
                let places: Vec<(usize, usize)> = values.iter().map(|&(_, at)| at).collect();
                assert_eq!(spans, expect.values, "seed {seed} piece {piece}");
                assert_eq!(places, expect.locations, "seed {seed} piece {piece}");
                assert_eq!(faults, expect.faults, "seed {seed} piece {piece}");
                assert_eq!(exhausted, end, "seed {seed} piece {piece}");
            }
        }
    }

    /// The walk holds a bounded window, not the stream: a long stream of records fed a block at a
    /// time keeps its bytes to the release's block and a read or two past the first value not taken.
    #[test]
    fn the_walk_releases_what_it_has_read_7987() {
        let record = b"\x1e{\"id\":1,\"name\":\"user\"}\n";
        let mut walk = ModelSeqWalk::new(1);
        walk.start_source(None);
        let mut held = 0;
        for _ in 0..20_000 {
            walk.push(record);
            walk.advance();
            while walk.pop_value().is_some() {}
            walk.release();
            held = held.max(walk.window().0.len());
        }
        walk.end();
        walk.advance();
        assert!(held < RELEASE_MIN + 2 * 4096, "held {held} bytes");
        assert!(walk.exhausted().is_some());
    }
}
