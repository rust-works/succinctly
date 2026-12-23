//! Positions in the input text: line counts, the seams between files, and where jq's parser meets a fault.

use super::*;

/// What [`stitch_json_file_seams`] did to one file's bytes (#4305), which jq's own per-file
/// line counting does not see: jq counts a file's lines, and chunks its 4095-byte reads, over
/// the file as it was on disk (#4316).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Seam {
    /// How many bytes were moved onto the front of the file from the previous one. They
    /// are not this file's: neither their newlines nor their place in a read count here.
    pub(super) base: usize,
    /// How many of this file's own bytes were moved off its end onto the next one. They
    /// are still this file's to jq: its last read runs on into them.
    pub(super) moved_len: usize,
    /// Where the first newline among those moved bytes is, counted from the first of them
    /// (always before `moved_len`).
    pub(super) moved_newline: Option<usize>,
    /// The newlines in the previous file ahead of the `base` bytes moved off it: jq has counted
    /// them when it meets a fault in those bytes (#4376). When the bytes came from more than
    /// one file (an empty or all-tail file handed them on) these are the last file's, and
    /// `earlier` holds the others (#5936).
    pub(super) prev_lines: usize,
    /// Which file the last share came from: its position among the files stitched, which is the
    /// source tag of the file's values (#6004).
    pub(super) prev_source: usize,
    /// The files the `base` bytes came from before the last, front to back (#5936). `None`
    /// when they came from one file, which is nearly always.
    pub(super) earlier: Option<std::rc::Rc<[SeamPart]>>,
    /// Where each share of the moved bytes ended before the invalid-UTF-8 substitution, front to
    /// back as [`parts`](Self::parts) gives them (#5990): the ends there are offsets in the text,
    /// and a share can end inside a replacement, where jq's next read starts on a byte the text
    /// no longer has. `None` until the substitution has run on the file.
    pub(super) raw_ends: Option<std::rc::Rc<[usize]>>,
    /// How many bytes of the file come before its text that jq's first read of it holds: the BOM
    /// jq's parser skips, which its `fgets` still reads (#7569). The text's first line therefore
    /// starts that many bytes into the first 4095-byte read, and its later reads start that many
    /// bytes early. 0 for every file but the stream's first with bytes (and those the mark is cut
    /// across, #7566).
    pub(super) lead: usize,
}

/// One file's share of the bytes moved onto the front of a later file (#5936).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SeamPart {
    /// Where the share ends, counted from the front of the stitched bytes: jq's last read of
    /// that file ends there.
    pub(super) end: usize,
    /// The newlines in that file ahead of the share: jq has counted them when it meets a fault
    /// in it.
    pub(super) lines: usize,
    /// The file the share came from, by its position among the files stitched: the file jq's read
    /// of these bytes was in, so the file it names for a fault met in them (#6004).
    pub(super) source: usize,
}

impl Seam {
    /// This seam with `lines` more line breaks counted ahead of each share of its bytes that came off
    /// file `source` (#7024): that file's text was a window, which starts `lines` line breaks into the
    /// file, so the stitch counted the line breaks ahead of the share from the window's front.
    pub(super) fn with_lines_before_source(mut self, source: usize, lines: usize) -> Self {
        if lines == 0 || self.base == 0 {
            return self;
        }
        if self.prev_source == source {
            self.prev_lines += lines;
        }
        if let Some(earlier) = self.earlier.take() {
            self.earlier = Some(
                earlier
                    .iter()
                    .map(|part| SeamPart {
                        lines: part.lines + if part.source == source { lines } else { 0 },
                        ..part.clone()
                    })
                    .collect(),
            );
        }
        self
    }

    /// This seam once the first `dropped` bytes of the file's text are gone (#7480): a source read in
    /// windows drops its text up to a line start its line count has passed, which is never before the
    /// bytes moved onto its front, so they all go and the seam keeps only what was moved off its end.
    pub(super) fn after_front_dropped(self, dropped: usize) -> Self {
        if self.base == 0 || dropped == 0 {
            return self;
        }
        debug_assert!(dropped >= self.base, "a window drops the moved bytes whole");
        if dropped >= self.base {
            return Self {
                moved_len: self.moved_len,
                moved_newline: self.moved_newline,
                ..Self::NONE
            };
        }
        // patchcov: coverage tolerate reason="unreachable: the counter's line start, the most a window drops, is never before the moved bytes' end"
        Self {
            base: self.base - dropped,
            earlier: self.earlier.map(|earlier| {
                earlier
                    .iter()
                    .map(|part| SeamPart {
                        end: part.end.saturating_sub(dropped),
                        ..part.clone()
                    })
                    .collect()
            }),
            raw_ends: None,
            ..self
        }
        // patchcov: coverage end
    }

    pub(super) const NONE: Self = Self {
        base: 0,
        moved_len: 0,
        moved_newline: None,
        prev_lines: 0,
        prev_source: 0,
        earlier: None,
        raw_ends: None,
        lead: 0,
    };

    /// The file's own bytes: `raw` without the ones moved onto its front.
    pub(super) fn own<'r>(&self, raw: &'r [u8]) -> &'r [u8] {
        &raw[self.base.min(raw.len())..]
    }

    /// Only the front of the file was changed.
    #[cfg(test)]
    pub(super) fn base(base: usize) -> Self {
        Self { base, ..Self::NONE }
    }

    /// Every file's share of the moved bytes, front to back, with where each starts.
    fn parts(&self) -> impl Iterator<Item = (usize, SeamPart)> + '_ {
        let last = SeamPart {
            end: self.base,
            lines: self.prev_lines,
            source: self.prev_source,
        };
        let mut start = 0;
        self.earlier
            .iter()
            .flat_map(|earlier| earlier.iter().cloned())
            .chain(std::iter::once(last))
            .map(move |part| {
                let from = std::mem::replace(&mut start, part.end);
                (from, part)
            })
    }

    /// The share of the moved bytes holding the one at `at` (below `base`): where it starts and
    /// ends, and the newlines in its file ahead of it (#5936).
    fn part_at(&self, at: usize) -> (usize, SeamPart) {
        let mut found = None;
        for (start, part) in self.parts() {
            if at < part.end {
                return (start, part);
            }
            found = Some((start, part));
        }
        found.unwrap_or_default()
    }

    /// This seam once the file's stitched bytes (`raw_len` of them) have gone through jq's
    /// invalid-UTF-8 substitution ([`utf8_lossy_document`]), which changed them in the places
    /// `edits` name and so moves `base` (#4316) and the end of each share before it (#5936).
    /// `moved_len` and `moved_newline` stay as they are: they measure the file's own bytes as
    /// jq reads them, as [`EofTail`] does.
    ///
    /// Each end is placed by the substitution of the whole file, not of the bytes up to it (#5990):
    /// a character the end cuts and the bytes after it complete is no replacement, so the end is
    /// inside the character. An end inside a replacement has no place in the text, so it is put
    /// after it, and its place in the bytes as read is kept in `raw_ends`.
    pub(super) fn after_substitution(self, raw_len: usize, edits: &[SubstitutionEdit]) -> Self {
        let raw_ends: std::rc::Rc<[usize]> = self.parts().map(|(_, part)| part.end).collect();
        let text_end = |end: usize| {
            let end = end.min(raw_len);
            // The first edit that does not end before `end`: the one it is inside, or the next.
            let at = edits.partition_point(|edit| edit.raw.end <= end);
            match edits.get(at) {
                Some(edit) if edit.raw.start < end => edit.text.end,
                _ => match at.checked_sub(1).map(|i| &edits[i]) {
                    Some(edit) => end - edit.raw.end + edit.text.end,
                    None => end,
                },
            }
        };
        Self {
            base: text_end(self.base),
            earlier: self.earlier.map(|earlier| {
                earlier
                    .iter()
                    .map(|part| SeamPart {
                        end: text_end(part.end),
                        ..part.clone()
                    })
                    .collect()
            }),
            raw_ends: Some(raw_ends),
            ..self
        }
    }

    /// Where the read after the one that met a fault at `detected` starts in the file's bytes as
    /// read, when the fault is in a share of the moved bytes, the read ends where the share does
    /// (`resume`), and that end is inside a replacement: jq's read of the next file starts on a
    /// byte of the replaced run, which the text no longer has (#5990). `None` otherwise.
    pub(super) fn raw_start_inside_edit(
        &self,
        detected: usize,
        resume: usize,
        lossy: &LossySource,
    ) -> Option<usize> {
        let raw_ends = self.raw_ends.as_deref()?;
        // The share holding the fault, as `part_at` finds it; its end in the bytes as read is the
        // one at the same place in `raw_ends` (which keeps `parts` order).
        let (index, (_, part)) = self
            .parts()
            .enumerate()
            .find(|(_, (_, part))| detected < part.end)?;
        if part.end != resume {
            return None;
        }
        let raw_end = *raw_ends.get(index)?;
        lossy
            .edits
            .iter()
            .any(|edit| edit.raw.start < raw_end && raw_end < edit.raw.end)
            .then_some(raw_end)
    }
}

/// Incremental version of [`line_at`] for a caller visiting a monotonically
/// increasing sequence of `end` offsets into the same `bytes` (#1213) --
/// every per-value location in a multi-value document or `--seq`/`--slurp`
/// stream, not just a single error report. `line_at` itself scans from byte
/// 0 on every call; calling it once per value in an N-value input makes the
/// whole loop O(N^2) (confirmed: 80k JSON-lines records took ~27s wall time
/// against a real-jq baseline under half a second). This type instead scans
/// each byte of `bytes` at most once across the whole sequence of calls, by
/// remembering how far the previous call already counted.
///
/// `advance_to` must be called with non-decreasing `end` values -- the same
/// order [`find_json_values`] and the `--seq` reader already produce
/// their offsets in, since both are themselves single left-to-right scans.
pub(super) struct LineCounter<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) pos: usize,
    newlines_before_pos: usize,
    /// Where the line holding `pos` starts: one past the last newline before
    /// `pos`, for [`read_end_line`](Self::read_end_line).
    pub(super) line_start: usize,
    /// The first newline at or after some earlier position no later than
    /// `pos` (`bytes.len()` once none is left), or `None` before the first
    /// search: [`read_end_line`](Self::read_end_line) asks for the next
    /// newline after each value, and a line holding many values would
    /// otherwise be rescanned for each (#4308).
    pub(super) next_newline: Option<usize>,
    /// What [`stitch_json_file_seams`] did to `bytes`, whose lines are jq's lines of the file
    /// as it was on disk (#4316).
    pub(super) seam: Seam,
    /// The bytes jq's first read held before `bytes` while the counter is on the text's first line
    /// ([`Seam::lead`], #7569), and 0 once it is past a line break.
    pub(super) lead: usize,
    /// Where the invalid-UTF-8 substitution changed `bytes` (#7931, #7934): jq's 4,095-byte reads
    /// are counted over the bytes it read, so a read boundary is placed in those bytes and mapped
    /// back. Empty for a text that is the bytes jq read.
    pub(super) edits: &'a [SubstitutionEdit],
}

/// A [`LineCounter`]'s position without its text (#5661): only [`LineCounter::resume`] over
/// the text it was taken from can count from it.
#[derive(Debug, Clone)]
pub(super) struct LinePlace {
    pub(super) pos: usize,
    newlines_before_pos: usize,
    pub(super) line_start: usize,
    pub(super) next_newline: Option<usize>,
    pub(super) seam: Seam,
    pub(super) lead: usize,
}

impl LinePlace {
    /// Where the line holding the counter's position starts: what a text read in windows may drop
    /// up to without losing a count (#7023).
    pub(super) fn line_start(&self) -> usize {
        self.line_start
    }

    /// This place once the first `dropped` bytes of its text are gone, which must be no more than
    /// [`line_start`](Self::line_start): the line breaks counted so far stay counted, and every
    /// offset moves back. A cached next newline keeps its meaning; the text is only ever appended
    /// to at a line break, so a newline found at the end of the text was no end of the file.
    pub(super) fn after_dropping(mut self, dropped: usize) -> Self {
        debug_assert!(dropped <= self.line_start && dropped <= self.pos);
        self.pos -= dropped;
        self.line_start -= dropped;
        self.next_newline = self.next_newline.map(|at| at.saturating_sub(dropped));
        self
    }

    /// The line breaks before the counter's position.
    pub(super) fn newlines_before(&self) -> usize {
        self.newlines_before_pos
    }
}

impl<'a> LineCounter<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self::at_seam(bytes, Seam::NONE)
    }

    /// A counter for a file [`stitch_json_file_seams`] changed, which counts the lines of the
    /// file as it was on disk (#4316). Line 0 starts at `seam.base`, since the bytes before
    /// it were read from the earlier file, and the reads that end at `bytes.len()` go on
    /// into the `seam.moved_len` bytes moved to the next file.
    pub(super) fn at_seam(bytes: &'a [u8], seam: Seam) -> Self {
        let base = seam.base.min(bytes.len());
        Self {
            bytes,
            pos: base,
            newlines_before_pos: line_seed(),
            line_start: base,
            next_newline: None,
            lead: seam.lead,
            seam,
            edits: &[],
        }
    }

    /// This counter over a text the invalid-UTF-8 substitution made of the bytes jq read (#7931,
    /// #7934): its reads are counted over those bytes, as [`LossySource`] has them.
    pub(super) fn reading(mut self, lossy: Option<&'a LossySource>) -> Self {
        self.edits = lossy.map_or(&[], |lossy| lossy.edits.as_slice());
        self
    }

    /// `at` in the text, as an offset in the bytes jq read. Inside a replacement it is where the bytes
    /// it replaced start, but inside a string the substitution rewrote whole it is counted from the
    /// string's end, so its closing quote, where a fault in it is met, is the quote jq read.
    fn read_offset(&self, at: usize) -> usize {
        let edits = self.edits;
        if edits.is_empty() {
            return at;
        }
        let holding = edits.partition_point(|edit| edit.text.end <= at);
        match edits.get(holding) {
            Some(edit) if edit.text.start <= at && edit.text.len() > '\u{FFFD}'.len_utf8() => {
                (edit.raw.end + at)
                    .saturating_sub(edit.text.end)
                    .max(edit.raw.start)
            }
            _ => succinctly::jq::utf8_document::original_offset(edits, at),
        }
    }

    /// Where the read holding `at` ends in the bytes jq read, when that is inside a run of bytes the
    /// substitution replaced: the next read starts on a byte the text does not have (#5990, #7934).
    pub(super) fn read_end_inside_edit(&self, at: usize) -> Option<usize> {
        if self.edits.is_empty() {
            return None;
        }
        let raw_end = self.raw_chunk_end(at.max(self.line_start));
        // Only a run replaced by one U+FFFD (or dropped): its bytes start no token.
        let edit = self
            .edit_cut_at(raw_end)
            .filter(|edit| edit.text.len() <= '\u{FFFD}'.len_utf8())?;
        // Only when the read ends there, not at a line break before it.
        (self.read_end(at) == edit.text.end).then_some(raw_end)
    }

    /// The edit whose replaced bytes `raw`, an offset in the bytes jq read, falls strictly inside.
    fn edit_cut_at(&self, raw: usize) -> Option<&'a SubstitutionEdit> {
        let edits = self.edits;
        let at = edits.partition_point(|edit| edit.raw.end <= raw);
        edits.get(at).filter(|edit| edit.raw.start < raw)
    }

    /// Where a read that holds `at` and ends at `raw_end` in the bytes jq read ends in the text (#7934).
    /// A read that ends inside a replaced run ends past its replacement here, and
    /// [`read_end_inside_edit`](Self::read_end_inside_edit) says where it ends in the bytes.
    fn text_read_end(&self, raw_end: usize, at: usize) -> usize {
        let end = match self.edit_cut_at(raw_end) {
            // A string rewritten whole: counted from its end, as `read_offset` counts it.
            Some(edit) if edit.text.len() > '\u{FFFD}'.len_utf8() => (edit.text.end + raw_end)
                .saturating_sub(edit.raw.end)
                .max(edit.text.start),
            Some(edit) => edit.text.end,
            None => succinctly::jq::utf8_document::substituted_offset(self.edits, raw_end),
        };
        // A read holds the byte it is asked about, so reading always moves on.
        end.max(at + 1)
    }

    /// The end of the [`JQ_READER.read_len`](JQ_READER)-byte read holding `at`, in the bytes jq
    /// read.
    fn raw_chunk_end(&self, at: usize) -> usize {
        self.raw_line_start() + JQ_LINE_READS.end(self.offset_in_line(at)) - self.lead
    }

    /// Where the line holding the counter's position starts in the bytes jq read. On the text's first
    /// line that is where the file's own bytes start, which a replacement spanning the bytes moved onto
    /// the file's front can put before the text's start ([`Seam::raw_ends`], #5990): jq's reads of the
    /// file start on its first byte, inside that replacement.
    fn raw_line_start(&self) -> usize {
        let base = self.seam.base.min(self.bytes.len());
        match self.seam.raw_ends.as_deref().and_then(<[usize]>::last) {
            Some(&raw_base) if !self.edits.is_empty() && self.line_start == base => raw_base,
            _ => self.read_offset(self.line_start),
        }
    }

    /// A counter over a window of a file whose text starts at a line start, with `lines` line
    /// breaks before it (#6920): the lines it names are the file's.
    pub(super) fn set_lines_before(&mut self, lines: usize) {
        debug_assert!(
            self.pos == self.seam.base.min(self.bytes.len())
                && self.newlines_before_pos == line_seed()
        );
        self.newlines_before_pos = line_seed() + lines;
    }

    /// Where this counter is in its text, kept without a borrow of it between calls (#5661).
    pub(super) fn place(&self) -> LinePlace {
        LinePlace {
            pos: self.pos,
            newlines_before_pos: self.newlines_before_pos,
            line_start: self.line_start,
            next_newline: self.next_newline,
            seam: self.seam.clone(),
            lead: self.lead,
        }
    }

    /// The counter [`place`](Self::place) took, over the same `bytes`, to go on counting them.
    pub(super) fn resume(bytes: &'a [u8], place: &LinePlace) -> Self {
        Self {
            bytes,
            pos: place.pos,
            newlines_before_pos: place.newlines_before_pos,
            line_start: place.line_start,
            next_newline: place.next_newline,
            seam: place.seam.clone(),
            lead: place.lead,
            edits: &[],
        }
    }

    /// The length of the file as jq read it: `bytes` and the bytes moved off its end.
    pub(super) fn read_len(&self) -> usize {
        self.bytes.len() + self.seam.moved_len
    }

    /// jq's line for the value whose exclusive end offset is `end` (#4308):
    /// the number of newlines its reads have consumed once the value is
    /// complete, which is every newline up to the end of the read that
    /// completes it.
    ///
    /// jq reads its input with `fgets` into a 4096-byte buffer, so a read runs
    /// through the next newline or [`JQ_READER.read_len`](JQ_READER) bytes, counted from the
    /// start of the line. A string or container completes on its closing
    /// byte; a number or literal on the byte after it, or at the end. So
    /// `1 2\n` puts both values on line 1, where the newline-after-`end` rule
    /// of [`advance_to`](Self::advance_to) put `1` on line 0. Oracle-verified
    /// against jq 1.7.1: `1 2\n3\n` is 1, 1, 2; `"a" "b"\n\n"c"\n` is 1, 1,
    /// 3; `[1,\n2] 3\n4` is 2, 2, 2.
    ///
    /// Non-decreasing `end`s, as for `advance_to`; each byte is scanned a
    /// bounded number of times across the whole sequence.
    pub(super) fn read_end_line(&mut self, end: usize) -> usize {
        let end = end.min(self.bytes.len());
        let completes_at = match end.checked_sub(1).map(|last| self.bytes[last]) {
            Some(b'"' | b']' | b'}') => end - 1,
            _ => end,
        };
        if let Some((line, _)) = self.moved_read(completes_at) {
            return line;
        }
        self.line_at_read_of(completes_at)
    }

    /// The read holding `at`, a byte inside the bytes moved onto this file from the previous
    /// ones (#4376), which only a value or fault after a resumed fault can be in: the line jq has
    /// counted through the end of that read, and where it ends. Those bytes are the earlier
    /// files', so the read ends at the next newline, [`JQ_READER.read_len`](JQ_READER) bytes from
    /// the start of its line, or the end of the file `at` is in, which is the seam when it is the
    /// last (#5936); jq has counted that file's lines. `None` outside the moved bytes.
    pub(super) fn moved_read(&self, at: usize) -> Option<(usize, usize)> {
        let base = self.seam.base.min(self.bytes.len());
        if at >= base {
            return None;
        }
        let (start, part) = self.seam.part_at(at);
        let end = part.end.min(base);
        // A read is [`JQ_READER.read_len`](JQ_READER) bytes at most, counted from the start of the
        // line, as [`read_end`](Self::read_end) counts it for this file's own bytes (#7573): a
        // fault in the first 4095 bytes of a long first line is met before that line's break is
        // read.
        let line_start = self.bytes[start..at]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(start, |newline| start + newline + 1);
        let chunk_end = if self.edits.is_empty() {
            line_start + JQ_LINE_READS.end(at - line_start)
        } else {
            // #7934: in the bytes jq read, where the moved bytes hold a replacement.
            let raw_line = self.read_offset(line_start);
            self.text_read_end(
                raw_line + JQ_LINE_READS.end(self.read_offset(at) - raw_line),
                at,
            )
        };
        let read_end = match self.bytes[at..end].iter().position(|&b| b == b'\n') {
            Some(newline) if at + newline < chunk_end => at + newline + 1,
            _ => chunk_end.min(end),
        };
        Some((
            part.lines + count_newlines(&self.bytes[start..read_end]),
            read_end,
        ))
    }

    /// The file the moved byte at `at` came from, by its position among the files stitched, or
    /// `None` for a byte of this file's own (#6004).
    pub(super) fn moved_source(&self, at: usize) -> Option<usize> {
        (at < self.seam.base.min(self.bytes.len())).then(|| self.seam.part_at(at).1.source)
    }

    /// Where the read holding `at` ends, given that the last call was
    /// [`line_at_read_of`](Self::line_at_read_of) of `at`: one past the next
    /// newline, or the end of its [`JQ_READER.read_len`](JQ_READER) bytes, whichever is first
    /// (#4311). Uses the line start and next newline that call left behind, so
    /// it costs nothing more.
    pub(super) fn read_end(&self, at: usize) -> usize {
        let at = at.max(self.line_start);
        let chunk_end = if self.edits.is_empty() {
            self.line_start + JQ_LINE_READS.end(self.offset_in_line(at)) - self.lead
        } else {
            self.text_read_end(self.raw_chunk_end(at), at)
        };
        match self.next_newline {
            Some(newline) if newline < chunk_end && newline < self.read_len() => newline + 1,
            _ => chunk_end.min(self.read_len()),
        }
    }

    /// [`read_end_line`](Self::read_end_line) for the byte at `completes_at`
    /// itself (the end of input when it is `bytes.len()`): the newlines up to
    /// the end of the read holding it.
    pub(super) fn line_at_read_of(&mut self, completes_at: usize) -> usize {
        let completes_at = completes_at.min(self.bytes.len()).max(self.pos);
        let counted = &self.bytes[self.pos..completes_at];
        if let Some(last) = counted.iter().rposition(|&b| b == b'\n') {
            self.line_start = self.pos + last + 1;
            // A read starts after the line break: the mark jq's first read held is behind it.
            self.lead = 0;
        }
        self.newlines_before_pos += count_newlines(counted);
        self.pos = completes_at;
        let next = match self.next_newline {
            Some(at) if at >= completes_at => at,
            _ => self.bytes[completes_at..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or_else(
                    || {
                        // None in the file's own bytes: the moved ones may hold it.
                        self.bytes.len() + self.seam.moved_newline.unwrap_or(self.seam.moved_len)
                    },
                    |offset| completes_at + offset,
                ),
        };
        self.next_newline = Some(next);
        let same_read = next < self.read_len() && self.read_of(next) == self.read_of(completes_at);
        self.newlines_before_pos + usize::from(same_read)
    }

    /// Which of the reads of the line holding `at` (from `line_start`) holds it, counted from 0: the
    /// first read of the text's first line holds the [`lead`](Self::lead) bytes too (#7569).
    fn read_of(&self, at: usize) -> usize {
        JQ_LINE_READS.index(self.offset_in_line(at))
    }

    /// How far `at` is into the reads of the line holding it, as [`LineReads`](reader_model::LineReads)
    /// counts it: in the bytes jq read, from the line's start, with the first read of the text's first
    /// line holding the [`lead`](Self::lead) bytes too (#7569).
    fn offset_in_line(&self, at: usize) -> usize {
        self.read_offset(at) - self.raw_line_start() + self.lead
    }

    /// Same result [`line_at`] would return for this `end`, given every
    /// prior call passed a `end` no greater than this one.
    pub(super) fn advance_to(&mut self, end: usize) -> usize {
        let end = end.min(self.bytes.len());
        debug_assert!(
            end >= self.pos,
            "LineCounter::advance_to called with a smaller end than a previous call"
        );
        self.newlines_before_pos += count_newlines(&self.bytes[self.pos..end]);
        self.pos = end;
        let mut count = self.newlines_before_pos;
        if self.bytes.get(end) == Some(&b'\n') {
            count += 1;
        }
        count
    }
}

/// Number of `\n` bytes in `bytes` (#4160).
///
/// Fixed-width chunks with a `u8` accumulator rather than
/// `iter().filter().count()`: a chunk holds at most 64 newlines, so the
/// accumulator cannot overflow, and the inner loop is a plain compare-and-add
/// over a constant trip count that LLVM turns into vector code on every
/// target without per-architecture intrinsics. The `filter` form kept a
/// scalar `usize` counter live across the whole span, which is the term the
/// #4160 profile attributed to `LineCounter::advance_to` on a 2 MB document.
///
/// That it vectorizes is measured end to end (#4172), not pinned: no test or
/// guard row fails if a toolchain or a change to the fold stops LLVM doing so,
/// so a re-measurement is the check if this ever reads slower.
pub(super) fn count_newlines(bytes: &[u8]) -> usize {
    let mut chunks = bytes.chunks_exact(64);
    let mut total = 0usize;
    for chunk in &mut chunks {
        total += usize::from(
            chunk
                .iter()
                .fold(0u8, |n, &b| n.wrapping_add(u8::from(b == b'\n'))),
        );
    }
    total + chunks.remainder().iter().filter(|&&b| b == b'\n').count()
}

/// Where byte `offset` of `raws[file]` sits in jq's input, which reads every file as one
/// stream: the 1-based line it is on and the bytes before it on that line (#5497).
///
/// Only a refused document asks, and the run stops there, so the walk over everything before it
/// is paid at most once.
pub(super) fn jq_stream_position(raws: &[Vec<u8>], file: usize, offset: usize) -> (usize, usize) {
    let before = raws[..file]
        .iter()
        .map(Vec::as_slice)
        .chain([&raws[file][..offset]]);
    before.fold(StreamOrigin::ALONE.file, advance_position)
}

/// `at` (jq's 1-based line and the bytes before the position on that line) moved past `bytes`.
pub(super) fn advance_position((line, column): (usize, usize), bytes: &[u8]) -> (usize, usize) {
    match bytes.iter().rposition(|&b| b == b'\n') {
        Some(last) => (line + count_newlines(bytes), bytes.len() - last - 1),
        None => (line, column + bytes.len()),
    }
}

/// Where a text handed to one of the stream parsers starts in jq's input, for the position
/// jq's depth-limit message names (#5497): `file` is where its file starts, and `before` the
/// part of that file ahead of the text. The position within the file is resolved only for a
/// refused document.
#[derive(Clone, Copy)]
pub(super) struct StreamOrigin<'a> {
    pub(super) file: (usize, usize),
    pub(super) before: &'a [u8],
    /// The bytes jq's parser read of the text, when the invalid-UTF-8 substitution changed it
    /// (#5964): its message names the column over those.
    pub(super) read: Option<&'a [u8]>,
}

impl StreamOrigin<'_> {
    /// A text that is a whole input of its own (a `--slurpfile` file, the first file read).
    pub(super) const ALONE: StreamOrigin<'static> = StreamOrigin {
        file: (1, 0),
        before: &[],
        read: None,
    };

    /// The position of `text[offset]`, `text` being the text this origin places.
    pub(super) fn position(self, text: &[u8], offset: usize) -> (usize, usize) {
        advance_position(advance_position(self.file, self.before), &text[..offset])
    }
}

/// Per-value input location for the default document loop, resolved on
/// demand (#4160, #4178).
///
/// The line a value ends on is only ever read by a diagnostic (an evaluation
/// error, a write error, a depth panic report), and the M2 fast path never
/// reads it at all, so counting newlines up to every value's end up front
/// charged a full pass over the document to runs that report nothing.
/// [`LineCounter::advance_to`] counts from wherever the previous resolution
/// stopped, so a value whose location is never asked for costs nothing and
/// the next one that is asked for picks up its bytes: the whole loop stays
/// O(n) and every resolved line equals what an eager call per value gave.
/// `end` offsets must be non-decreasing across calls, as the splitter's are.
///
/// The M2 route calls [`at`](Self::at) itself, only where it reports an error;
/// the general route reads through a per-value [`LazyLocation`] (#4178). `at`
/// takes `&self` so that wrapper can share the locator with the M2 arm; the
/// counter sits behind a `RefCell` borrowed only for the duration of one
/// `advance_to`, which calls nothing back.
pub(super) struct ValueLocator<'a> {
    pub(super) counter: RefCell<LineCounter<'a>>,
    pub(super) filename: Option<&'a str>,
    /// A slurped array names its last source's EOF line, not a line in the
    /// synthesized buffer (#1520).
    pub(super) slurp_eof: Option<usize>,
}

impl<'a> ValueLocator<'a> {
    /// `seam` is what [`stitch_json_file_seams`] did to `raw` ([`LineCounter::at_seam`], #4316).
    pub(super) fn new(
        raw: &'a [u8],
        filename: Option<&'a str>,
        slurp_eof: Option<usize>,
        seam: Seam,
    ) -> Self {
        Self {
            counter: RefCell::new(LineCounter::at_seam(raw, seam)),
            filename,
            slurp_eof,
        }
    }

    /// This locator over a text the invalid-UTF-8 substitution made of the bytes jq read, whose
    /// reads are counted in those bytes ([`LineCounter::reading`], #7934).
    /// The edits are a file's ([`LossySource`]) or a window's (#7938).
    pub(super) fn reading_edits(self, edits: &'a [SubstitutionEdit]) -> Self {
        let mut counter = self.counter.into_inner();
        counter.edits = edits;
        Self {
            counter: RefCell::new(counter),
            ..self
        }
    }

    /// This locator over a window of a file, with `lines` line breaks before the window (#6920).
    pub(super) fn with_lines_before(self, lines: usize) -> Self {
        self.counter.borrow_mut().set_lines_before(lines);
        self
    }

    /// The location of the value whose exclusive end offset is `end`.
    pub(super) fn at(&self, end: usize) -> InputLocation {
        let line = match self.slurp_eof {
            Some(eof_line) => eof_line,
            None => self.counter.borrow_mut().read_end_line(end),
        };
        InputLocation::at(self.filename, line)
    }
}

/// One value's input location, resolved the first time a diagnostic reads it
/// and kept for the rest of that value (#4178).
///
/// The general (non-M2) path of the document loop hands the location to the
/// evaluator glue, which reads it from several independent error arms; this
/// lets each of them ask without the loop paying a newline count for every
/// value that reports nothing.
pub(super) struct LazyLocation<'l, 'a> {
    pub(super) locator: &'l ValueLocator<'a>,
    pub(super) end: usize,
    pub(super) resolved: OnceCell<InputLocation>,
}

impl<'l, 'a> LazyLocation<'l, 'a> {
    pub(super) fn new(locator: &'l ValueLocator<'a>, end: usize) -> Self {
        Self {
            locator,
            end,
            resolved: OnceCell::new(),
        }
    }

    pub(super) fn get(&self) -> &InputLocation {
        self.resolved.get_or_init(|| self.locator.at(self.end))
    }
}

/// jq's line number for the value whose exclusive end offset is `end` within
/// `bytes`, by the newline-after-`end` rule: right for a value its line ends
/// on and for the end of input. A JSON document's values use
/// [`LineCounter::read_end_line`] instead, which also places a value that
/// completes mid-line (#4308).
///
/// jq's `(at <file>:<line>)` marker names the line on which the input value
/// *ends*, so callers pass the exclusive end offset from [`find_json_values`].
/// jq's counter is the number of `\n` bytes its lexer has consumed by the
/// time the value's boundary is confirmed: every newline strictly before
/// `end`, plus exactly one byte of trailing lookahead if it exists and is a
/// newline. It is zero-based, not one-based — a value ending before any `\n`
/// reports line 0. Only for a single, one-off lookup (a parse-error report,
/// reached at most once per input) -- a caller visiting many `end` values
/// for the same `bytes` in increasing order (one location per value in a
/// multi-value document) must use [`LineCounter`] instead, or an O(n) scan
/// per call becomes an O(n^2) loop (#1213).
pub(super) fn line_at(bytes: &[u8], end: usize) -> usize {
    let end = end.min(bytes.len());
    let mut count = count_newlines(&bytes[..end]);
    if bytes.get(end) == Some(&b'\n') {
        count += 1;
    }
    count
}

/// jq's `(at <file>:<line>)` line once its parser has stopped on a malformed
/// value starting at `start` (#2961, #4308): every newline up to the end of the
/// read in which jq detects the fault, by [`LineCounter::line_at_read_of`]'s
/// read model. One definition for the default document loop and the
/// materializing input path.
///
/// Where jq detects it is where a parser that accepts jq's spellings first
/// fails, [`validate_jq_lenient`](succinctly::json::validate::validate_jq_lenient),
/// with two adjustments: jq checks a string's contents only once the string is
/// complete, so a fault inside one is detected at its closing quote, and a value
/// cut off at the end of input at the end. Oracle-verified against jq 1.7.1
/// (the marker after a `try input` reaches the error): `0\n[1,\n2,\n}\n` line
/// 4, `0\n{"a":\n1 2}\n` line 3, `0\n[\n"a<TAB>b"]\n` line 3, `1\n2 }\n\n\n`
/// line 2.
///
/// `seam` is what [`stitch_json_file_seams`] did to `bytes` ([`LineCounter::at_seam`], #4316).
pub(super) fn parse_error_line(bytes: &[u8], start: usize, seam: Seam, stream: bool) -> usize {
    parse_error_line_after(bytes, start, seam, stream, 0)
}

/// [`parse_error_line`] for a window of a file with `lines_before` line breaks before it (#6920).
pub(super) fn parse_error_line_after(
    bytes: &[u8],
    start: usize,
    seam: Seam,
    stream: bool,
    lines_before: usize,
) -> usize {
    let mut counter = LineCounter::at_seam(bytes, seam);
    counter.set_lines_before(lines_before);
    counter.line_at_read_of(parse_error_detection(bytes, start, stream))
}

/// The fault in the malformed value starting at `start`, as jq meets it
/// (#4311): the byte it detects it at ([`parse_error_detection`]), its line,
/// and where jq resumes reading -- the start of the read after the one holding
/// that byte, which runs through the next newline or to the end of its
/// [`JQ_READER.read_len`](JQ_READER) bytes; the end of input when the fault is there. jq
/// discards what is left of that read, so `1 } 2\n3\n` reads `1`, the error,
/// then `3`.
///
/// `counter` is carried across the faults of one source, whose starts only
/// increase, so a source with many faults is scanned once rather than from its
/// first byte per fault.
pub(super) fn meet_fault(
    counter: &mut LineCounter<'_>,
    bytes: &[u8],
    start: usize,
    stream: bool,
) -> (usize, usize, usize) {
    let detected = parse_error_detection(bytes, start, stream);
    if let Some((line, resume)) = counter.moved_read(detected) {
        // The fault is met inside the bytes moved onto this file from the previous ones
        // (#4316), so the read holding it is that file's: it ends at the next newline or at
        // that file's end, and jq has counted that file's lines through it. The counter's own
        // reads start after the seam.
        return (detected, line, resume);
    }
    let line = counter.line_at_read_of(detected);
    let resume = if detected >= bytes.len() {
        bytes.len()
    } else {
        counter.read_end(detected)
    };
    (detected, line, resume)
}

/// How many bytes of `text`, which jq's parser reads on into from a fault, a loop that resumes
/// past faults has to split and parse (#7470, #7611): through the byte at which jq's parser meets
/// the first fault in `text` ([`jq::jq_stream_fault_offset`]), whatever the fault, and on to the end
/// of the character it is in; all of it when the parser meets none before the end. `--stream`
/// (`stream`) reads with jq's streaming parser, which that model is not, so all of it there.
///
/// jq stops on that byte and drops the rest of its read, so nothing after it changes the values
/// before it or the fault. But the value holding a fault can run to the end of the text (a deeply
/// nested document, or `[x[x[x...` with its closers at the end), and the splitter, the index and
/// the validators each walked it whole, once per read the loop resumed at: quadratic in the text
/// after the first fault. The cut ends inside the malformed value or just after it, so the
/// splitter stops at the value's start, where over the whole text the malformed span starts, with
/// the same values before it.
pub(super) fn fault_cut(text: &[u8], stream: bool) -> usize {
    if stream {
        return text.len();
    }
    let Some(at) = jq::jq_stream_fault_offset(text) else {
        return text.len();
    };
    // A `&str` caller slices at the cut, so it ends on a character boundary.
    let mut cut = at + 1;
    while text.get(cut).is_some_and(|&b| b & 0xC0 == 0x80) {
        cut += 1;
    }
    cut
}

/// The line jq's parser stands on when it meets the fault that ends `raw`'s clean prefix of
/// `parsed` values, or `None` when the splitter finds no fault there (#5555).
pub(super) fn slurp_fault_at(raw: &str, seam: Seam, parsed: usize, stream: bool) -> Option<usize> {
    let (spans, split_error) = split_json_values(raw.as_bytes());
    let start = spans.get(parsed).map(|&(start, _)| start).or(split_error)?;
    let mut faults = LineCounter::at_seam(raw.as_bytes(), seam);
    Some(meet_fault(&mut faults, raw.as_bytes(), start, stream).1)
}

/// Whether jq never reads the value at `span` because the fault in the
/// malformed value starting at `malformed` is detected on the very byte that
/// completes it (#4311). A number or literal completes on the byte after it, so
/// one directly followed by a faulty byte is lost to the error (`2]`, `true}`,
/// `2@` read nothing); a string or container completes on its own closing byte
/// and is read (`"a"]`, `[1]]`), as is a token whose follower is not itself the
/// fault (`2 ]`, `2"a<TAB>b"`). Oracle-verified against jq 1.7.1.
pub(super) fn bare_token_lost_to_fault(
    bytes: &[u8],
    span: (usize, usize),
    malformed: usize,
    stream: bool,
) -> bool {
    let (start, end) = span;
    !matches!(bytes.get(start), Some(b'"' | b'[' | b'{'))
        && parse_error_detection(bytes, malformed, stream) == end
}

/// Whether the malformed value at `malformed` is the stream's last byte, a `[`, `{` or `"`, straight
/// after the bare number or literal at `span`: the shape where jq's parser has completed that token
/// when it meets the end of input (#6004, #7810). A number or literal completes on the byte after
/// it, and here that byte opens the container or string the end of input leaves unfinished, so the
/// token is a value before the fault is raised. When the read that completed it is the read that
/// reached the end ([`final_read_holds_last_byte`]), the fault is named `<unknown>`. (jq 1.7.1's
/// slurp held the token too, `printf '1[' | jq -cs .` printing `[1]` before the error; jq 1.8.2
/// prints the error alone, and so does `succinctly jq` since #7807.) With white space between
/// (`1 [`, `2 "`), after a string or container (`"a"[`, `"a""`), or with text after the quote
/// (`2"abc`), the value was complete before the read met the fault, and the fault is named after
/// the file as usual. Oracle-verified against jq 1.7.1.
pub(super) fn bare_token_before_final_opener(
    bytes: &[u8],
    span: (usize, usize),
    malformed: usize,
) -> bool {
    let (start, end) = span;
    end == malformed
        && malformed + 1 == bytes.len()
        && matches!(bytes[malformed], b'[' | b'{' | b'"')
        && !matches!(bytes.get(start), Some(b'"' | b'[' | b'{'))
}

/// Whether jq's read that reaches the end of a source holds the source's last byte, which it
/// does unless the last line fills its [`JQ_READER.read_len`](JQ_READER)-byte reads exactly and
/// leaves an empty final read ([`EofTail::final_read_start`]). Then the token
/// [`bare_token_before_final_opener`] finds was completed by a read before the one that reached
/// the end, and the fault keeps the file's name: 4,093 spaces then `2[` (4,095 bytes, one full
/// read) is named `<stdin>:0`, where 4,092 or 4,094 spaces are named `<unknown>` (#7810). jq's
/// reads count the bytes as read, before the invalid-UTF-8 substitution (#5964), and the first
/// `seam.base` bytes were moved onto this source from an earlier one (#4316).
pub(super) fn final_read_holds_last_byte(
    text: &[u8],
    seam: &Seam,
    lossy: Option<&LossySource>,
) -> bool {
    let (read, base) = match lossy {
        Some(lossy) => (lossy.original.as_slice(), lossy.original_offset(seam.base)),
        None => (text, seam.base),
    };
    EofTail::final_read_start(read, base.min(read.len())) < read.len()
}

/// The byte at which jq detects the fault in the malformed value starting at
/// `start`: see [`parse_error_line`].
pub(super) fn parse_error_detection(bytes: &[u8], start: usize, stream: bool) -> usize {
    use succinctly::json::validate::{validate_jq_lenient, ValidationErrorKind as Kind};
    let start = start.min(bytes.len());
    let validated = validate_jq_lenient(&bytes[start..]);
    // #4349: an invalid UTF-8 byte inside a string stops the raw validation first, though jq
    // substitutes U+FFFD for it before it reads the string. Look for the fault it does meet in
    // the substituted copy, and place it at the same byte of the original.
    let validated = match validated {
        Err(error) if matches!(error.kind, Kind::InvalidUtf8) => {
            match fault_past_invalid_utf8(&bytes[start..]) {
                Some(found) => found,
                None => Err(error),
            }
        }
        other => other,
    };
    match validated {
        Err(error) => {
            let at = start + error.position.offset;
            match error.kind {
                // The validator's own depth limit is not jq's: jq meets its limit at the bracket
                // its parser refuses (#5497).
                Kind::NestingTooDeep { .. } => {
                    jq::jq_depth_fault_offset(&bytes[start..]).map_or(at, |offset| start + offset)
                }
                Kind::UnclosedString | Kind::UnexpectedEof { .. } => bytes.len(),
                Kind::UnexpectedCharacter {
                    expected: "string key",
                    ..
                } => {
                    // #7987: a container in key position was read again from its own bracket, by
                    // the validator, whose depth limit is not jq's and counted none of the
                    // containers around it: `{` then 256 `[` is refused by jq at the last `[`, and
                    // `{` then 255 `[` closed by 255 `]` and `}` at the `}`. jq's parser reads the
                    // value from its first byte; the end of the input when it meets no fault.
                    if stream {
                        non_string_key_fault(bytes, at, stream)
                    } else {
                        jq::jq_stream_fault_offset(&bytes[start..])
                            .map_or(bytes.len(), |offset| start + offset)
                    }
                }
                Kind::ControlCharacter { .. }
                | Kind::InvalidEscape { .. }
                | Kind::InvalidUnicodeEscape { .. }
                | Kind::UnpairedSurrogate { .. } => string_close_from(bytes, at),
                // A number a quote ends (`1e"`, `-"`, `1."`) is checked as the quote arrives, so
                // jq meets the fault at the quote itself. The string it opens is part of what the
                // read drops, not a token to complete: taken for one, a string that never closes
                // put the fault at the end of the input (#5925).
                Kind::InvalidNumber { .. } if bytes.get(at) == Some(&b'"') => at,
                // jq's lexer takes a whole token before its parser sees it: a
                // string where a separator belongs is refused at its closing
                // quote, and a bad literal or number (`truex`, `1x`) at the
                // delimiter that ends it.
                _ => token_end(bytes, at),
            }
        }
        // The splitter refused a value this parser accepts: place it where it
        // starts.
        Ok(()) => start,
    }
}

/// The byte at which jq detects the fault of a non-string value standing where an object key
/// belongs, `{1.5e3`, `{true`, `{[1]` (#5645, #5655). jq's lexer takes the value without
/// complaint, so the fault is met only at the token after it: its closing quote for a string,
/// its delimiter for a number or literal, itself for a structural byte, the end of input when
/// there is none. The reads between the value and that token are one run of bytes to jq, which
/// is why the read it resumes at is the one holding the next token, not the one holding the
/// value. A malformed token (`{x`, `{1x`) is met at its own end, and a fault inside a container
/// before its own end.
///
/// `--stream` reads with jq's streaming parser, which refuses a container in key position at its
/// bracket, so `stream` keeps the bracket there; a number or literal is deferred by both.
fn non_string_key_fault(bytes: &[u8], at: usize, stream: bool) -> usize {
    use succinctly::json::validate::{validate_jq_lenient, ValidationErrorKind as Kind};
    let value_end = match bytes.get(at) {
        Some(b'[' | b'{') if !stream => match validate_jq_lenient(&bytes[at..]) {
            // A container that runs to the end of input: the fault is met there.
            Ok(()) => return bytes.len(),
            Err(error) if matches!(error.kind, Kind::TrailingContent) => at + error.position.offset,
            // A fault inside the container is met before the container is a value.
            Err(_) => return parse_error_detection(bytes, at, stream),
        },
        Some(&b) if !is_jq_token_boundary(b) => {
            let end = token_end(bytes, at);
            if validate_jq_lenient(&bytes[at..end]).is_err() {
                return end;
            }
            end
        }
        // `--stream`'s bracket, the trailing comma's `}`, a stray `:` or `]`, a string: met at
        // the byte itself.
        _ => return at,
    };
    let next = value_end
        + bytes[value_end..]
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            .count();
    token_end(bytes, next)
}

/// The first fault in `tail` once the invalid UTF-8 bytes in its strings are substituted, as
/// jq reads it (#4349), with the position moved back to the matching byte of `tail`: `Ok(())`
/// when there is none. `None` when the substitution cannot be mapped back one-for-one (it is
/// checked against the copy's length), and the raw fault is used.
pub(super) fn fault_past_invalid_utf8(
    tail: &[u8],
) -> Option<core::result::Result<(), succinctly::json::validate::ValidationError>> {
    let substituted = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(tail);
    let mut error = match succinctly::json::validate::validate_jq_lenient(substituted.as_bytes()) {
        Ok(()) => return Some(Ok(())),
        Err(error) => error,
    };
    // Each invalid run is one U+FFFD (three bytes) in the copy; walk both.
    let (mut original, mut copy) = (0, 0);
    let target = error.position.offset;
    let mut mapped = None;
    let mut rest = tail;
    while !rest.is_empty() {
        let (valid, invalid) = match core::str::from_utf8(rest) {
            Ok(_) => (rest.len(), 0),
            Err(e) => (
                e.valid_up_to(),
                e.error_len()
                    .unwrap_or_else(|| rest.len() - e.valid_up_to()),
            ),
        };
        rest = &rest[valid + invalid..];
        if mapped.is_none() && target < copy + valid {
            mapped = Some(original + (target - copy));
        }
        original += valid;
        copy += valid;
        if invalid > 0 {
            if mapped.is_none() && target < copy + 3 {
                mapped = Some(original);
            }
            original += invalid;
            copy += 3;
        }
    }
    // One-for-one means the copy is the original with each invalid run replaced by one U+FFFD
    // and nothing else: not jq's collapse-or-drop of a run, nor an escape the copy re-spells.
    // A length check alone lets a drop and a re-spelling cancel, so compare the bytes.
    if copy != substituted.len()
        || substituted.as_bytes() != String::from_utf8_lossy(tail).as_bytes()
    {
        return None;
    }
    error.position.offset = mapped.unwrap_or(tail.len());
    Some(Err(error))
}

/// Where jq's lexer completes the token at `at`: a string's closing quote, the
/// delimiter after a run of literal or number bytes (every byte up to a boundary,
/// whatever it is: `\` is part of the run, #4376), or `at` itself for a structural byte
/// (#4308). A NUL ends the run too, and is met where it stands: the parser checks the token
/// before it there and then refuses the NUL (#7966, [`jq::INVALID_CHARACTER`]).
pub(super) fn token_end(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at) {
        Some(b'"') => string_close_from(bytes, at + 1),
        Some(&b) if b != 0 && !is_jq_token_boundary(b) => bytes[at..]
            .iter()
            .position(|&b| b == 0 || is_jq_token_boundary(b))
            .map_or(bytes.len(), |offset| at + offset),
        _ => at,
    }
}

/// The closing quote of the string `at` is inside (past backslash escapes),
/// or the end of input when it never closes.
fn string_close_from(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at,
            _ => at += 1,
        }
    }
    bytes.len()
}

/// jq reads all of its input files as **one concatenated byte stream** (#4305), so a token
/// still open where a file ends continues at the start of the next one: `1` then `2\n` is
/// the single number `12`, `{"a":` then `1}\n` is `{"a":1}`, `tr` then `ue\n` is `true`.
/// Each file here is indexed and located on its own, so the open tail of a file is moved onto
/// the front of the next, which leaves every file a run of whole tokens the per-file machinery
/// already handles. jq completes such a value while reading the later file, so the later
/// file is also the one `input_filename` and a diagnostic name for it, which is where the
/// tail now sits.
///
/// An open tail is a truncated container or string, or a bare number or keyword that runs to
/// the end of the file (it ends only at the next byte). A file that is only that tail
/// (an empty file between two others leaves it standing) hands it on again. The last file has
/// no successor and is left alone, as is a malformed token no later file can repair.
///
/// The moved tail keeps its newlines, but jq counts each file's lines over the file as it
/// was on disk (#4316), so the returned vector records, per file, what was moved onto its
/// front and off its end ([`Seam`]); a line counter for that file is made from it
/// ([`LineCounter::at_seam`]).
///
/// `resumes` is set for a program using `input`/`inputs`, which reads past a parse error the
/// way jq does (#4311), so the search for the open tail does too ([`open_tail_start`]); any
/// other program stops at the first parse error and never reads what follows it.
///
/// `leads` are the BOM cuts [`strip_leading_json_bom`] made, one per file or none (#7921): the
/// search past a fault resumes at the end of jq's read, and the reads of a file's first line start
/// that many bytes before its text ([`Seam::lead`]), so the returned seams carry them.
pub(super) fn stitch_json_file_seams<'a>(
    raws: impl Iterator<Item = &'a mut Vec<u8>>,
    resumes: bool,
    stream: bool,
    leads: &[usize],
) -> Vec<Seam> {
    let seeds = leads
        .iter()
        .map(|&lead| Seam { lead, ..Seam::NONE })
        .collect();
    stitch_json_file_seams_onto(raws, resumes, stream, seeds)
}

/// [`stitch_json_file_seams`] over files of which some already start with bytes moved onto them
/// (#7480): `seams[i]`, where given, is what was moved onto the front of file `i` before (the lazy
/// route carries a document a file ends inside onto the next file as it reaches that end), and the
/// stitch goes on from it as it would from a carry of its own.
pub(super) fn stitch_json_file_seams_onto<'a>(
    raws: impl Iterator<Item = &'a mut Vec<u8>>,
    resumes: bool,
    stream: bool,
    mut seams: Vec<Seam>,
) -> Vec<Seam> {
    let mut raws: Vec<&mut Vec<u8>> = raws.collect();
    seams.extend(std::iter::repeat_n(
        Seam::NONE,
        raws.len().saturating_sub(seams.len()),
    ));
    let Some(last) = raws.len().checked_sub(1) else {
        return seams;
    };
    let mut stitcher = SeamStitcher::default();
    for (index, raw) in raws.iter_mut().enumerate() {
        let carry = stitcher.take_carry(&mut seams[index]);
        let own_from = carry.len();
        if !carry.is_empty() {
            // #7750: the file goes on the end of the carry, which is the longer of the two when one
            // value spans many files: only the file's own bytes are copied.
            // Exact, not amortized: a doubled capacity on a multi-gigabyte file is the cost.
            let mut joined = carry;
            joined.reserve_exact(raw.len());
            joined.extend_from_slice(raw);
            **raw = joined;
        }
        let reader = stitcher.take_reader();
        if index < last {
            // #7750: a value carried from the files before, which jq's parser has read up to this
            // file, goes on with this file's own bytes only. A file it is still open at the end of is
            // all tail, as `open_tail_start` finds it; one it closes or faults in is read whole by it,
            // once, so each byte of a value spread over every file is read once in all, not again at
            // every file boundary from the value's first byte.
            let continued = reader.filter(|_| own_from > 0).and_then(|mut reader| {
                (reader.read(raw, own_from) == jq::TailRead::Open).then_some(reader)
            });
            let tail = match continued {
                Some(reader) => {
                    let text: &[u8] = raw;
                    debug_assert!(
                        text.len() > 1 << 20
                            || open_tail_start(text, resumes, seams[index].clone(), stream)
                                == Some(0),
                        "the reader of a carried value answers as a scan of the file from its front"
                    );
                    Some((0, Some(reader)))
                }
                None => open_tail_start_reading(raw, resumes, seams[index].clone(), stream),
            };
            if let Some((start, reader)) = tail {
                let tail = if start == 0 {
                    std::mem::take(&mut **raw)
                } else {
                    raw.split_off(start)
                };
                stitcher.move_tail(index, &mut seams[index], start, tail, raw, resumes);
                stitcher.reader = reader;
            }
        }
    }
    seams
}

/// The open tail [`stitch_json_file_seams`] has cut off the end of one file and not yet put on the
/// front of the next, one file at a time (#7024: the windowed route stitches as it reaches each file's
/// end, and shares this with the whole-file route so the two cannot word a seam differently).
#[derive(Default)]
pub(super) struct SeamStitcher {
    pub(super) carry: Vec<u8>,
    /// The files `carry` was cut from, front to back (#5936), each with the newlines in it ahead
    /// of its share: one file nearly always, more when an empty or all-tail file handed it on.
    carry_parts: Vec<SeamPart>,
    /// jq's parser after reading `carry`, when that is one container or string still open
    /// (#7750): the next file is read on from it, not from the value's first byte again.
    pub(super) reader: Option<jq::JqOpenTail>,
    /// The windowed route's mark that `carry` is text it validated whole ([`window::Place`]).
    pub(super) carry_validated: bool,
}

impl SeamStitcher {
    /// The reader of the carry [`take_carry`](Self::take_carry) handed out last, if it has one.
    pub(super) fn take_reader(&mut self) -> Option<jq::JqOpenTail> {
        self.reader.take()
    }

    /// The bytes to put on the front of the next file, whose seam records them: empty when the
    /// last file left none.
    pub(super) fn take_carry(&mut self, seam: &mut Seam) -> Vec<u8> {
        if self.carry.is_empty() {
            return Vec::new();
        }
        seam.base = self.carry.len();
        let mut parts = std::mem::take(&mut self.carry_parts);
        let last = parts.pop().unwrap_or_default();
        seam.prev_lines = last.lines;
        seam.prev_source = last.source;
        seam.earlier = (!parts.is_empty()).then(|| parts.into());
        std::mem::take(&mut self.carry)
    }

    /// File `index`, whose bytes (with the carry already on its front) are `head` followed by `tail`
    /// from `start`, hands `tail` on to the next file. `seam` is the file's own, which records what was
    /// moved off it. With `resumes` the newlines ahead of each share are counted from `head`; without,
    /// nothing reads them and `head` can be empty.
    pub(super) fn move_tail(
        &mut self,
        index: usize,
        seam: &mut Seam,
        start: usize,
        tail: Vec<u8>,
        head: &[u8],
        resumes: bool,
    ) {
        self.carry = tail;
        let carry = &self.carry;
        // Only a fault met in the moved bytes reads the newlines, and only a resuming
        // program meets one.
        let newlines = |bytes: &[u8]| if resumes { count_newlines(bytes) } else { 0 };
        let base = seam.base;
        self.carry_parts = if start < base {
            // A tail that starts inside what was moved onto this file takes bytes of the
            // files before it along, cut where the tail starts, and all of this file's own.
            let mut parts: Vec<SeamPart> = seam
                .parts()
                .filter(|(_, part)| part.end > start)
                .map(|(from, part)| SeamPart {
                    end: part.end - start,
                    lines: part.lines
                        + newlines(&head[from.min(start).min(head.len())..start.min(head.len())]),
                    source: part.source,
                })
                .collect();
            if carry.len() > base - start {
                parts.push(SeamPart {
                    end: carry.len(),
                    lines: 0,
                    source: index,
                });
            }
            parts
        } else {
            vec![SeamPart {
                end: carry.len(),
                lines: newlines(seam.own(head)),
                source: index,
            }]
        };
        debug_assert!(
            self.carry_parts
                .windows(2)
                .all(|pair| pair[0].end < pair[1].end)
                && self.carry_parts.first().is_some_and(|part| part.end > 0)
                && self.carry_parts.last().map(|part| part.end) == Some(carry.len()),
            "the shares are non-empty, ascending, and end with the carried bytes"
        );
        // The part of it that is this file's own, which jq's reads of the file go on
        // into (a tail that began in an earlier file is that file's).
        let own = carry.get(base.saturating_sub(start)..).unwrap_or(&[]);
        seam.moved_len = own.len();
        seam.moved_newline = own.iter().position(|&b| b == b'\n');
    }
}

/// Where the open tail of a file starts ([`stitch_json_file_seams`]), if it has one.
///
/// With `resumes`, the search goes on past a malformed value where jq resumes reading
/// (#4311): a program whose `input` catches the error reads on, so a token cut off after it
/// still continues in the next file. A malformed value is then found as `get_inputs` finds
/// it ([`split_json_values_strict`]), since a fault the lenient splitter lets through moves
/// where jq resumes. Without it, the first value the splitter refuses ends the search.
pub(super) fn open_tail_start(
    raw: &[u8],
    resumes: bool,
    seam: Seam,
    stream: bool,
) -> Option<usize> {
    open_tail_start_reading(raw, resumes, seam, stream).map(|(start, _)| start)
}

/// [`open_tail_start`], and jq's parser after reading the tail when the tail is a container or string
/// it holds open (#7750), for the next file to be read on from ([`SeamStitcher`]).
fn open_tail_start_reading(
    raw: &[u8],
    resumes: bool,
    seam: Seam,
    stream: bool,
) -> Option<(usize, Option<jq::JqOpenTail>)> {
    let mut faults = LineCounter::at_seam(raw, seam);
    let mut offset = 0;
    loop {
        let split = if resumes {
            // #7470, #7611: past a fault, only through the next fault.
            let rest = &raw[offset..];
            let read = if offset > 0 {
                &rest[..fault_cut(rest, stream)]
            } else {
                rest
            };
            split_json_values_strict(read)
        } else {
            split_json_values(&raw[offset..])
        };
        let fault = split.1.map(|at| offset + at);
        let last = split
            .0
            .last()
            .map(|&(start, end)| (offset + start, offset + end));
        if let Some(tail) = open_tail_after_split_reading(raw, fault, last) {
            return Some(tail);
        }
        // Whole, or malformed at a byte no later file can repair, after which jq resumes.
        let start = fault.filter(|_| resumes)?;
        let (_, _, resume) = meet_fault(&mut faults, raw, start, stream);
        if resume >= raw.len() {
            return None;
        }
        offset = resume;
    }
}

/// Where the open tail of `raw` starts, given how the splitter ended on it: at `fault`, its first
/// malformed byte, when that is a token the end of the file cuts off (a truncated token runs into the
/// end of the file; anything else is a malformed byte); and when every token is whole (`fault` is
/// `None`), at the bare number or keyword at the very end, which only the next byte delimits. `last` is
/// the span of the last value. Shared with the windowed route, which makes the same cut at the end of
/// a file (#7024).
///
/// #7750: with jq's parser after reading a container or string tail it holds open ([`tail_cut_off`]),
/// for the next file to be read on from.
pub(super) fn open_tail_after_split_reading(
    raw: &[u8],
    fault: Option<usize>,
    last: Option<(usize, usize)>,
) -> Option<(usize, Option<jq::JqOpenTail>)> {
    match fault {
        Some(start) => match tail_cut_off(&raw[start..]) {
            TailCut::Malformed => None,
            TailCut::Open(reader) => Some((start, Some(reader))),
            TailCut::BareToken => Some((start, None)),
        },
        None => bare_token_at_end(raw, last).map(|start| (start, None)),
    }
}

/// Where the bare number or keyword that ends `raw` starts, given the span of its last value: only the
/// next byte would delimit it, so a later file can continue it ([`open_tail_start`], and the windowed
/// route's own end of a file, #7024).
pub(super) fn bare_token_at_end(raw: &[u8], last: Option<(usize, usize)>) -> Option<usize> {
    last.filter(|&(start, end)| end == raw.len() && !matches!(raw[start], b'{' | b'[' | b'"'))
        .map(|(start, _)| start)
}

/// Whether `tail`, which starts at the first byte of a token the splitter could not finish,
/// is cut off by the end of the file rather than malformed: an unclosed container or string,
/// or a bare token with no byte after it to end it.
///
/// #7750: a container or string is cut off only if jq's parser, reading it, meets no fault before
/// the end. The brackets and quotes alone cannot tell: in `[x"]` + `1\n2\n` the stray quote looks
/// like a string the next file goes on with, but jq's parser stops at the `x`, drops the rest of its
/// read and parses on from the next line of this file. Carried onto the next file, the fault and the
/// values after it were read there, so `input_filename` named that file (#7751), a file that did not
/// open between the two was met before the fault (#7753), and a program reading past the fault ran
/// into the failure and stopped (#7750). The brackets are checked first, so only a text that ends
/// inside a container or string pays for the parser, and it reads each byte once: the reader goes on
/// with the next file's bytes from where it stopped ([`tail_cut_off`]).
pub(super) fn token_runs_to_end(tail: &[u8]) -> bool {
    !matches!(tail_cut_off(tail), TailCut::Malformed)
}

/// How a token the splitter could not finish ends, by [`tail_cut_off`].
enum TailCut {
    /// Not cut off by the end of the file: malformed.
    Malformed,
    /// A container or string jq's parser holds open and has met no fault in, with the parser after
    /// reading it.
    Open(jq::JqOpenTail),
    /// A bare token with no byte after it to end it.
    BareToken,
}

/// [`token_runs_to_end`], with jq's parser after reading a container or string it holds open.
fn tail_cut_off(tail: &[u8]) -> TailCut {
    match tail.first() {
        Some(b'{' | b'[' | b'"') => {
            let mut reader = jq::JqOpenTail::new();
            if reader.read(tail, 0) == jq::TailRead::Open {
                TailCut::Open(reader)
            } else {
                TailCut::Malformed
            }
        }
        _ if brackets_run_to_end(tail) => TailCut::BareToken,
        _ => TailCut::Malformed,
    }
}

/// [`token_runs_to_end`] by the brackets and quotes alone: a container or string still open by them,
/// or a bare token with no boundary after it.
fn brackets_run_to_end(tail: &[u8]) -> bool {
    match tail.first() {
        Some(b'{' | b'[') => {
            let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
            for &b in tail {
                if in_string {
                    match (escaped, b) {
                        (true, _) => escaped = false,
                        (false, b'\\') => escaped = true,
                        (false, b'"') => in_string = false,
                        _ => {}
                    }
                } else {
                    match b {
                        b'"' => in_string = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.saturating_sub(1);
                            // The container closed: a complete value, however malformed
                            // (`[1 2]`), and what follows it is another token's to judge.
                            if depth == 0 {
                                return false;
                            }
                        }
                        _ => {}
                    }
                }
            }
            in_string || depth > 0
        }
        Some(b'"') => {
            let (mut escaped, mut closed) = (false, false);
            for &b in &tail[1..] {
                match (escaped, b) {
                    (true, _) => escaped = false,
                    (false, b'\\') => escaped = true,
                    (false, b'"') => {
                        closed = true;
                        break;
                    }
                    _ => {}
                }
            }
            !closed
        }
        // jq's literal boundary ([`is_jq_token_boundary`]).
        Some(_) => !tail.iter().any(|&b| is_jq_token_boundary(b)),
        None => false,
    }
}

/// Whether jq's parser refuses the value `span`. An invalid UTF-8 byte inside a string is not
/// a refusal: jq substitutes U+FFFD for it before the string is read (#1743), so a span that
/// only fails on one is judged after the same substitution (#4335). The raw check comes first
/// and settles every span that fails for another reason, or none: only a span whose first error
/// is the invalid byte pays for the substitution.
///
/// [`parse_error_detection`] places a fault past such a byte the same way (#4349).
pub(super) fn span_is_refused_by_jq(span: &[u8]) -> bool {
    use succinctly::json::validate::{validate_jq_lenient, ValidationErrorKind as Kind};
    match validate_jq_lenient(span) {
        Ok(()) => false,
        Err(error) if matches!(error.kind, Kind::InvalidUtf8) => validate_jq_lenient(
            succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(span).as_bytes(),
        )
        .is_err(),
        Err(_) => true,
    }
}
