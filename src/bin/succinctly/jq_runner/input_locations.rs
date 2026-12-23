//! Which file and line an input ended at: `input_filename`, `input_line_number` and error markers.

use super::*;

/// `input_filename`'s name for each input source tag (#3046): one per file,
/// or a single unnamed source (stdin) when no file was given.
pub(super) fn input_names(files: &[std::path::PathBuf]) -> Vec<Option<String>> {
    if files.is_empty() {
        vec![None]
    } else {
        files.iter().map(|p| Some(input_display_name(p))).collect()
    }
}

/// What `get_search_list`/`get_jq_origin`/`get_prog_origin` report for this
/// run (#3046), each as jq 1.7.1 computes it:
///
/// - the search list is the `-L` directories, each resolved to its real path
///   when it exists and kept as given when it does not (`-L lib` is
///   `["/abs/cwd/lib"]`, `-L nope` is `["nope"]`), or jq's own default list,
///   which [`jq::cli_context`] supplies;
/// - the jq origin is the directory part of the path the binary was invoked
///   by, as typed and not resolved -- `.` for a bare name found on `PATH`, the
///   symlink's own directory for a symlink (jq 1.7.1: `(cd / && jq -n
///   get_jq_origin)` is `"."`);
/// - the program origin is the resolved directory of the `-f` file, or the
///   working directory.
pub(super) fn program_context(args: &JqCommand) -> jq::cli_context::ProgramContext {
    let jq_origin =
        std::env::args_os()
            .next()
            .map(|argv0| match std::path::Path::new(&argv0).parent() {
                Some(dir) if !dir.as_os_str().is_empty() => dir.to_string_lossy().to_string(),
                _ => ".".to_string(),
            });
    let prog_origin = match &args.program_file {
        Some(path) => std::fs::canonicalize(path)
            .ok()
            .and_then(|p| p.parent().map(|dir| dir.to_string_lossy().to_string())),
        None => std::env::current_dir()
            .ok()
            .map(|dir| dir.to_string_lossy().to_string()),
    };
    jq::cli_context::ProgramContext {
        search_list: args
            .library_path
            .iter()
            .map(|p| {
                std::fs::canonicalize(p)
                    .unwrap_or_else(|_| p.clone())
                    .to_string_lossy()
                    .to_string()
            })
            .collect(),
        jq_origin,
        prog_origin,
    }
}

/// 1-based number of the last line carrying content.
///
/// Used only as `extend_from_ends`'s ends/values-mismatch fallback -- *not*
/// what `--slurp` reports at EOF (#1520 found that assumption wrong; see
/// `line_at`'s use in the `slurp_eof_line` computation above instead, which
/// is what jq's own marker actually counts there -- an empty input and one
/// with content but no trailing newline both report line `0`, where
/// `content_lines` would report `1` for the latter).
fn content_lines(raw: &str) -> usize {
    raw.lines().count().max(1)
}

/// Sentinel `per_value` line meaning "no real position" (#1542 -- a
/// `--seq` trailing record real jq itself never resolves). Never a real
/// line number: every genuine line comes from an actual newline count or
/// 1-based line index, bounded by the input's own byte length, and no real
/// input has close to `u64::MAX` lines (#7472: a 4 GiB file of newlines does
/// have `u32::MAX` of them, so lines are 64 bits). [`InputLocations::resolve`] checks
/// for it once, centrally, so every consumer of a `(source, line)` pair --
/// [`get`](InputLocations::get)'s direct lookup *and* the shared
/// `input`/`inputs` queue's `#1309` `ErrorAt::Live` path, which reads
/// straight from [`per_value`](InputLocations::per_value) -- answers
/// `<unknown>` the same way, rather than only the direct-lookup path
/// checking a side flag `resolve` itself didn't know about.
///
/// Value comes from the library crate's own `jq::UNKNOWN_INPUT_LINE` (#1549)
/// rather than an independently-picked sentinel here: this same raw value
/// also crosses into the shared `input`/`inputs`/`input_line_number` queue
/// (`seed_remaining_inputs`, below), so `builtin_input_line_number` needs to
/// recognize the exact sentinel this side emits -- previously it didn't,
/// and reported the raw `u32::MAX` (`4294967295`) instead of real jq's own
/// `0` for a dropped trailing `--seq -s` record.
pub(super) const UNKNOWN_LINE: u64 = jq::UNKNOWN_INPUT_LINE;

#[cfg(test)]
std::thread_local! {
    /// #7472: line breaks every source's line count starts after, for a test that counts from just
    /// below 2^32 without a 4 GiB input. Only the counters of a source read whole take it (not a
    /// window's carried count). 0 unless a test sets it.
    pub(crate) static TEST_LINE_SEED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The line breaks a source's line count starts after: 0, but in a test that sets
/// [`TEST_LINE_SEED`] (#7472).
#[inline(always)]
pub(crate) fn line_seed() -> usize {
    #[cfg(test)]
    {
        TEST_LINE_SEED.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        0
    }
}

/// A source tag no input has: once jq has closed its stream it names no file,
/// so `input_filename` answers `null` after reading a location tagged with it
/// (#3201's deferred `--seq -s` warning). Paired with [`UNKNOWN_LINE`], which
/// renders the `(at <unknown>)` marker before the tag is ever looked up.
pub(super) const NO_SOURCE: u32 = u32::MAX;

/// Source locations for the values returned by [`get_inputs`].
///
/// Kept apart from the values and stored as `(source, line)` pairs: an owned
/// [`InputLocation`] per value would outweigh the values themselves on
/// line-oriented modes like `-R`, where every value is one short string.
#[derive(Debug, Default)]
pub struct InputLocations {
    /// File name per source, `None` for stdin.
    pub(super) files: Vec<Option<String>>,
    /// `(source index, 1-based line)` per value. Empty means there is no input
    /// to point at (`-n`), which jq renders as `<unknown>`. A line of
    /// [`UNKNOWN_LINE`] means the same thing for one specific value within
    /// an otherwise-populated table (#1542). 8 bytes per value, and a run per
    /// 2^32 lines past 2^32 (#7472).
    pub(super) per_value: jq::LineTable,
    /// How the input stream ends, for [`exhausted`](Self::exhausted) (#4303);
    /// `None` where it was not recorded, which keeps the per-value fallback.
    pub(super) eof_tail: Option<EofTail>,
    /// Whether the last source is a file that did not open (#6480), where jq's reader ends.
    pub(super) unopened_tail: bool,
    /// Whether the last value completes only at the end of the input, and so is read at that
    /// file, line 0 (#6480): [`last_value_reaches_end`].
    pub(super) last_value_at_tail: bool,
    /// Whether the text's first fault is at its end, after jq's reader asked past the last file,
    /// and so is raised at that file, line 0 (#6480).
    pub(super) fault_at_tail: bool,
}

/// How an input stream ends, which decides jq's `(at ...)` marker once every
/// input is consumed (#4303).
///
/// jq names the last source at that source's own newline count, unless the
/// read that hit the end of input is the one that completed the stream's last
/// value; then it says `<unknown>`. jq reads each file with `fgets` into a
/// 4096-byte buffer, so a read ends after a newline or after
/// [`JQ_READER.read_len`](JQ_READER) bytes, and the read that reaches the end is the one left
/// short of both (or an empty one). A string or container completes on its
/// closing byte; a number or `true`/`false`/`null` on the byte after it, or at
/// the end of input. Under `-R` every line is a value, completed by its
/// newline. Oracle-verified against jq 1.7.1 (`-n '[inputs] | error("y")'`):
///
/// ```text
/// 1\n2\n3\n               => f:3          1\n2\n3                => <unknown>
/// 3\n\n                    => f:2          1 2 3<space>           => <unknown>
/// 1<space x4093>           => <unknown>    1<space x4094>         => f:0
/// <space x4094>1           => <unknown>    (a full read; `1` completes at the end)
/// `1` then an empty file   => <unknown>    `1` then `\n`           => second:1
/// (-R) a\n<space>           => <unknown>    (-R) a\nb\n             => f:2
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EofTail {
    /// Newlines in the last source (64 bits, as jq counts them: #7472).
    pub(super) newlines: u64,
    /// Whether the read that reached the end of input completed a value.
    pub(super) unknown: bool,
}

#[cfg(test)]
std::thread_local! {
    /// How many times [`EofTail::of`] scanned a whole stream on this thread, for the tests that
    /// pin the lazy route (#5855): a clean stream the route takes needs none.
    pub(super) static STRICT_EOF_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl EofTail {
    /// The tail of `sources`, in command-line order, read as JSON text or, with
    /// `raw`, as `-R` lines.
    ///
    /// `seams` is what [`stitch_json_file_seams`] did to each source (#4316): the last
    /// source's own lines and reads start after the bytes moved onto it, which belong to an
    /// earlier file's reads. Nothing is moved off the last source.
    pub(super) fn of(sources: &[&[u8]], raw: bool, seams: &[Seam], stream: bool) -> Self {
        #[cfg(test)]
        STRICT_EOF_SCANS.with(|n| n.set(n.get() + 1));
        let base = sources.len().checked_sub(1).map_or(0, |last| {
            seams
                .get(last)
                .map_or(0, |seam| seam.base)
                .min(sources[last].len())
        });
        let newlines = line_seed()
            + sources
                .last()
                .map_or(0, |last| count_newlines(&last[base..]));
        let unknown = if raw {
            Self::raw_line_ends_at_eof(sources)
        } else {
            Self::json_value_completes_in_final_read(
                sources,
                seams.last().cloned().unwrap_or_default(),
                stream,
            )
        };
        Self {
            newlines: newlines as u64,
            unknown,
        }
    }

    /// `-R`: whether bytes follow the stream's last newline, which may sit in
    /// an earlier source. A line without its newline completes at the end.
    fn raw_line_ends_at_eof(sources: &[&[u8]]) -> bool {
        for bytes in sources.iter().rev() {
            match bytes.iter().rposition(|&b| b == b'\n') {
                Some(at) => return at + 1 < bytes.len(),
                None if !bytes.is_empty() => return true,
                None => {}
            }
        }
        false
    }

    /// JSON: whether the stream's last value completes in the read that
    /// reaches the end of input. The last source's first `base` bytes were moved there from
    /// an earlier file (#4316) and are not part of its reads.
    fn json_value_completes_in_final_read(sources: &[&[u8]], seam: Seam, stream: bool) -> bool {
        let Some((&last, earlier)) = sources.split_last() else {
            return false;
        };
        let final_read = Self::final_read_start(last, seam.base.min(last.len()));
        // The last thing jq completes in this source: a value, or a parse error
        // where its reads meet the fault. Past a fault jq resumes at its next
        // read (#4311), so the stream's last event may follow one.
        let mut faults = LineCounter::at_seam(last, seam);
        let mut last_event = None;
        let mut offset = 0;
        loop {
            // #7470, #7611: past a fault, only through the next fault.
            let rest = &last[offset..];
            let read = if offset > 0 {
                &rest[..fault_cut(rest, stream)]
            } else {
                rest
            };
            let (values, malformed) = split_json_values_strict(read);
            if let Some(&(start, end)) = values.last() {
                // At `last.len()` for a bare token that the end of input completes.
                last_event = Some(offset + Self::completes_at(&last[offset..], start, end));
            }
            let Some(start) = malformed else {
                break;
            };
            let (detected, _, resume) = meet_fault(&mut faults, last, offset + start, stream);
            last_event = Some(detected);
            if resume >= last.len() {
                break;
            }
            offset = resume;
        }
        match last_event {
            Some(completes_at) => completes_at >= final_read,
            // No value of its own: a bare number or literal that ends an
            // earlier source is completed by this one's first byte, or at the
            // end when it is empty, and that is the final read only when the
            // whole of this source is.
            None => final_read == 0 && Self::ends_in_bare_token(earlier),
        }
    }

    /// Where jq completes the value spanning `start..end` of `bytes`: a string or container on
    /// its closing byte, a number or literal at the byte after it (or at the end of input).
    pub(super) fn completes_at(bytes: &[u8], start: usize, end: usize) -> usize {
        Self::completes_at_byte(bytes[start], end)
    }

    /// [`completes_at`](Self::completes_at) for a value whose first byte is `first`.
    fn completes_at_byte(first: u8, end: usize) -> usize {
        if matches!(first, b'"' | b'[' | b'{') {
            end - 1
        } else {
            end
        }
    }

    /// Where the read that reaches the end of `last` starts. Reads restart after each newline
    /// and take at most [`JQ_READER.read_len`](JQ_READER) bytes, so a last line that fills its
    /// reads exactly leaves an empty final read. The first `base` bytes are not this source's
    /// (#4316).
    pub(super) fn final_read_start(last: &[u8], base: usize) -> usize {
        let line_start = last[base..]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(base, |at| base + at + 1);
        JQ_LINE_READS.start_before(line_start, last.len())
    }

    /// [`of`](Self::of) for the one source [`lazy_json_scan`] accepted, from the spans it found
    /// (#5661). Such a stream has no fault, so its last event is its last document, which
    /// completes on its closing byte or, for a number or literal, at the byte after it: the
    /// answer [`json_value_completes_in_final_read`](Self::json_value_completes_in_final_read)
    /// reaches with a strict scan of the whole source.
    ///
    /// `base` is how many of the source's first bytes were moved onto it from an earlier file
    /// (#4316, #5857): they are not part of its reads or its lines.
    pub(super) fn of_clean_source(bytes: &[u8], spans: &[(usize, usize)], base: usize) -> Self {
        let last = spans.last().map(|&(start, end)| (bytes[start], end));
        Self::of_clean_text(bytes, last, base)
    }

    /// [`of_clean_source`](Self::of_clean_source) for the stream's last document given as its first
    /// byte and where it ends in `bytes`, which a text read in windows keeps in place of its start
    /// (#7023). `bytes` starts at a line start, so the answer is the whole text's but for the line
    /// breaks before it, which [`DroppedText::count_in`] adds.
    pub(super) fn of_clean_text(bytes: &[u8], last: Option<(u8, usize)>, base: usize) -> Self {
        let base = base.min(bytes.len());
        let final_read = Self::final_read_start(bytes, base);
        let unknown =
            last.is_some_and(|(first, end)| Self::completes_at_byte(first, end) >= final_read);
        Self {
            newlines: (line_seed() + count_newlines(&bytes[base..])) as u64,
            unknown,
        }
    }

    /// Whether the last non-empty source ends in a number or literal with no
    /// byte after it, so the next byte read completes it.
    fn ends_in_bare_token(sources: &[&[u8]]) -> bool {
        let Some(bytes) = sources.iter().rev().find(|bytes| !bytes.is_empty()) else {
            return false;
        };
        bare_token_at_end(bytes, split_json_values(bytes).0.last().copied()).is_some()
    }
}

/// How a `--seq` stream ends for an `input` that runs past it (#6146): [`EofTail`]'s rule over the
/// values the `--seq` reader yielded (`ranges`, offsets into the concatenation of `sources`; a
/// value the materializer would drop is not told apart here, as it is for the locations, because
/// the reader has already checked the grammar).
pub(super) fn seq_eof_tail(
    sources: &[(Option<usize>, Vec<u8>)],
    ranges: &[(usize, usize)],
) -> EofTail {
    let Some((_, last)) = sources.last() else {
        return EofTail {
            newlines: 0,
            unknown: false,
        };
    };
    let total: usize = sources.iter().map(|(_, raw)| raw.len()).sum();
    let unknown = ranges.last().is_some_and(|&(start, end)| {
        // The value's first byte, found by walking the sources' lengths: no concatenation.
        let mut base = 0;
        let first = sources.iter().find_map(|(_, raw)| {
            let at = start.checked_sub(base).filter(|&at| at < raw.len());
            base += raw.len();
            at.map(|at| raw[at])
        });
        first.is_some_and(|first| {
            EofTail::completes_at_byte(first, end)
                >= total - last.len() + EofTail::final_read_start(last, 0)
        })
    });
    // #7260: a resumed stream's one source starts that many line breaks in.
    let base = if sources.len() == 1 {
        crate::cli::jq_seq_reader::seeded_line_base()
    } else {
        0
    };
    EofTail {
        newlines: (count_newlines(last) + base) as u64,
        unknown,
    }
}

impl InputLocations {
    pub(super) fn new(files: Vec<Option<String>>) -> Self {
        Self {
            files,
            per_value: jq::LineTable::new(),
            eof_tail: None,
            unopened_tail: false,
            last_value_at_tail: false,
            fault_at_tail: false,
        }
    }

    /// Ends the input at the file `name`, which was named last and did not open (#6480): it is a
    /// source past the others, and a read that reaches the end leaves jq's position there at line
    /// 0, under `-s` too.
    pub(super) fn end_at_unopened_tail(&mut self, name: String) {
        self.files.push(Some(name));
        self.unopened_tail = true;
    }

    /// Where every read past the end leaves jq's position when the last file named did not open
    /// (#6480): at that file, line 0, however many reads go past it, and whatever a producer
    /// found at the end of the last file that did open.
    pub(super) fn unopened_end(&self) -> Option<(u32, u64)> {
        self.unopened_tail.then(|| (self.last_src(), 0))
    }

    /// Where the last value is read when it completes only at the end of the input, whose last
    /// file did not open (#6480): [`unopened_end`](Self::unopened_end).
    pub(super) fn last_value_end(&self) -> Option<(u32, u64)> {
        self.unopened_end().filter(|_| self.last_value_at_tail)
    }

    /// Where a fault at the end of the text is raised when the last file did not open (#6480):
    /// [`unopened_end`](Self::unopened_end).
    pub(super) fn fault_end(&self) -> Option<(u32, u64)> {
        self.unopened_end().filter(|_| self.fault_at_tail)
    }

    /// Has the reads past the end move on from it as jq's do (#4303), where the stream's own end
    /// was recorded or after a slurp, or stay at a last file that did not open (#6480).
    pub(super) fn count_reads_past_end(&self, slurp: bool) {
        if self.unopened_tail {
            jq::hold_reads_past_end();
        } else if self.eof_tail.is_some() || slurp {
            jq::count_reads_past_end();
        }
    }

    /// Locations for an input with nothing to point at (`-n`).
    pub(super) fn unknown() -> Self {
        Self::default()
    }

    /// Locations for a single value at an already-resolved location, or at
    /// no location at all (`at.line.is_none()`, #1542 -- stored as
    /// [`UNKNOWN_LINE`]).
    ///
    /// Always pushes exactly one `per_value` entry regardless of `at`:
    /// slurp mode always produces exactly one value, so `get_inputs`'s
    /// `values`/`locations` invariant ("one location per value") must hold
    /// here unconditionally -- the seeding `.zip()` in `run_jq` silently
    /// truncates to the shorter side on a mismatch instead of erroring, so
    /// a skipped push here previously lost the whole slurped document to
    /// `input`/`inputs` (debug-build panic on the `debug_assert_eq!`
    /// guarding that zip, release-build silent empty output instead of
    /// jq's own `[]`) -- confirmed live against jq 1.7.1: `printf '' | jq
    /// -c -s '., inputs'` prints `[]`.
    /// [`single`](Self::single) for a slurp's one value, whose source is the last file named when
    /// it did not open (`unopened_tail`, #6480).
    pub(super) fn single_at_end(at: InputLocation, unopened_tail: bool) -> Self {
        let mut locations = Self::single(at);
        locations.unopened_tail = unopened_tail;
        locations
    }

    pub(super) fn single(at: InputLocation) -> Self {
        let mut locations = Self::new(vec![at.file.clone()]);
        match at.line {
            Some(line) => locations.push(0, line),
            None => locations.per_value.push(0, UNKNOWN_LINE),
        }
        locations
    }

    /// Appends the location of the next value. A `line` of `usize::MAX` is [`UNKNOWN_LINE`]
    /// carried through a `usize` (`UNKNOWN_LINE as usize`), on any width of `usize`.
    pub(super) fn push(&mut self, src: usize, line: usize) {
        let line = if line == usize::MAX {
            UNKNOWN_LINE
        } else {
            line as u64
        };
        self.per_value.push(src as u32, line);
    }

    pub(super) fn len(&self) -> usize {
        self.per_value.len()
    }

    /// Keeps the locations of the first `len` values only (ADR-0033 step 5: the reader model reads
    /// the rest of the input again).
    pub(super) fn truncate_values(&mut self, len: usize) {
        if len < self.per_value.len() {
            self.per_value = self.per_value.iter().take(len).collect();
        }
    }

    /// Record one location per value from the values' end offsets in `raw`.
    ///
    /// Falls back to the last content line for every value when the counts
    /// disagree — modes that skip unparsable records can produce fewer values
    /// than the scan found offsets, and a wrong line is worse than a vague one.
    ///
    /// `seam` is what [`stitch_json_file_seams`] did to `raw` ([`LineCounter::at_seam`], #4316).
    ///
    /// `ends` is already non-decreasing (this crate's own caller,
    /// `find_json_values`, is a single left-to-right scan), so one shared
    /// `LineCounter` keeps this whole loop O(n) rather than the O(n^2) a
    /// per-value `line_at` rescan from byte 0 produced (#1213). `--seq`'s
    /// own per-value locations no longer go through this helper at all
    /// (#1808): a boundary-spanning record's own file can't be recovered
    /// from an isolated `raw`, so `build_seq_values`/`seq_values_with_indices`
    /// track offsets across the whole multi-file stream directly instead.
    ///
    /// `lossy` is what the invalid-UTF-8 substitution made `raw` of, whose reads jq counts in the
    /// bytes it read ([`LineCounter::reading`], #7934).
    pub(super) fn extend_from_ends(
        &mut self,
        src: usize,
        raw: &str,
        seam: Seam,
        lossy: Option<&LossySource>,
        ends: &[usize],
        values: usize,
    ) {
        self.extend_from_ends_after(src, raw, seam, lossy, ends, values, 0);
    }

    /// [`extend_from_ends`](Self::extend_from_ends) over a `raw` that is the file from a line start
    /// on, with `lines_before` line breaks ahead of it (#7023).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn extend_from_ends_after(
        &mut self,
        src: usize,
        raw: &str,
        seam: Seam,
        lossy: Option<&LossySource>,
        ends: &[usize],
        values: usize,
        lines_before: usize,
    ) {
        if ends.len() == values {
            let mut line_counter = LineCounter::at_seam(raw.as_bytes(), seam).reading(lossy);
            line_counter.set_lines_before(lines_before);
            for &end in ends {
                self.push(src, line_counter.read_end_line(end));
            }
        } else {
            // patchcov: coverage tolerate-line reason="unreachable: the reader's ends are one per value (kept for the callers whose counts differ)"
            let line = lines_before + content_lines(raw.get(seam.base..).unwrap_or(raw));
            for _ in 0..values {
                self.push(src, line);
            }
        }
    }

    /// Location of the value at `idx`.
    pub fn get(&self, idx: usize) -> InputLocation {
        match self.per_value.get(idx) {
            Some((src, line)) => self.resolve(src, line),
            None => InputLocation::unknown(),
        }
    }

    /// The `(source, line)` pairs, in input order, for seeding the shared
    /// input queue (#1309). The queue carries the tag rather than the file
    /// name; [`resolve`](Self::resolve) turns it back -- including a
    /// [`UNKNOWN_LINE`] tag, so a value with no real position (#1542) still
    /// answers `<unknown>` once it's popped back off the queue and resolved
    /// via `ErrorAt::Live`, the same as it would through [`get`](Self::get).
    /// File name per source tag, `None` for stdin.
    pub(super) fn files(&self) -> &[Option<String>] {
        &self.files
    }

    pub(super) fn per_value(&self) -> &jq::LineTable {
        &self.per_value
    }

    /// The value at `idx`'s own source index, gated the same way
    /// [`resolve`](Self::resolve) gates it for the `(at <file>:<line>)`
    /// marker: `None` when that row's line is [`UNKNOWN_LINE`] (#3202), not
    /// just when `idx` is out of range. Shares `resolve`'s own
    /// `line == UNKNOWN_LINE` check rather than re-deriving it, so
    /// `jq::cli_context::set_current_source`'s caller can't drift from what
    /// `get`/`resolve` already treat as "no real position" the way #1549
    /// found `input_line_number` had.
    pub(super) fn source_at(&self, idx: usize) -> Option<u32> {
        let (src, line) = self.per_value.get(idx)?;
        (line != UNKNOWN_LINE).then_some(src)
    }

    /// Turn a raw `(source, line)` -- as handed back by
    /// `jq::current_input_location` -- into a printable location.
    pub(super) fn resolve(&self, src: u32, line: u64) -> InputLocation {
        if line == UNKNOWN_LINE {
            return InputLocation::unknown();
        }
        InputLocation::at(
            self.files.get(src as usize).and_then(Option::as_deref),
            line as usize,
        )
    }

    /// Index of the last source on the command line (0 for stdin, or when
    /// there is exactly one source), shared by [`exhausted`](Self::exhausted)
    /// and [`slurp_eof`](Self::slurp_eof) -- both encode the same "jq's
    /// parser ends up at the last source" rule, just at different moments.
    pub(super) fn last_src(&self) -> u32 {
        self.files.len().saturating_sub(1) as u32
    }

    /// Where jq's `(at ...)` marker settles once every input is consumed
    /// (#1309, item 5).
    ///
    /// jq names the file its parser has open at EOF, which is the *last* file
    /// on the command line, at that file's own newline count -- or says
    /// `<unknown>` when the read that reached the end completed the stream's
    /// last value ([`EofTail`], #4303). Where the tail was not recorded, this
    /// falls back to line 0 when that file contributed no document of its own
    /// and its last document's line otherwise, which agrees except after
    /// trailing blank lines and where jq says `<unknown>`. Oracle-verified
    /// against jq 1.7.1:
    ///
    /// ```text
    /// jq -n 'input,input'       one.json empty.json  => empty.json:0
    /// jq -n 'input,input'       empty.json one.json  => one.json:1
    /// jq -n 'input,input,input' one.json two.json    => two.json:1
    /// printf '' | jq -n 'input'                      => <stdin>:0
    /// ```
    ///
    /// No files at all means stdin, whose tag is 0 and whose name is `None`,
    /// so the same arithmetic yields `<stdin>`.
    ///
    /// **`--slurp` is the exception, and it is total:** slurping consumes the
    /// entire input to build one value, so jq has no file position left to
    /// name and reports `<unknown>` regardless of how many files were given or
    /// what they held. `slurping` therefore short-circuits to `None`. Note
    /// this reaches only *exhaustion* — a non-input error under `-s` still
    /// reports the slurped value's own location, which is the ordinary
    /// `Fixed`/`resolve` path and needs nothing special here. Oracle-verified:
    ///
    /// ```text
    /// jq -s '., input'    a.json b.json  => <unknown>   (not b.json:1)
    /// jq -R -s '., input' < two-lines    => <unknown>
    /// jq -s 'error("x")'  a.json b.json  => b.json:1    (unchanged)
    /// ```
    pub(super) fn exhausted(&self, slurping: bool) -> Option<(u32, u64)> {
        let last_src = self.last_src();
        if self.unopened_tail {
            return Some((last_src, 0));
        }
        if slurping {
            return None;
        }
        // #4303: the stream's own end, where it was recorded. The fallback
        // below reads the last document's line instead, which differs after
        // trailing blank lines and misses `<unknown>`.
        if let Some(tail) = self.eof_tail {
            return (!tail.unknown).then_some((last_src, tail.newlines));
        }
        Some(match self.per_value.last() {
            Some((src, line)) if src == last_src => (last_src, line),
            _ => (last_src, 0),
        })
    }

    /// Where `--slurp`'s single combined value's `(at ...)` marker points
    /// (#1520), as a raw `(source, line)` tag -- the same `Option` shape
    /// [`exhausted`](Self::exhausted) returns, for the same reason (`None`
    /// means "no position to point at", i.e. `<unknown>`; the caller
    /// resolves `Some` to a printable name only once it's actually needed):
    /// the last source on the command line, at `eof_line` -- that source's
    /// own newline count (`line_at(bytes, bytes.len())` at the call site
    /// above), or `None` when the caller found `--seq`'s trailing record
    /// truncated/malformed (#1542).
    ///
    /// The same "last source" rule as `exhausted`, but slurp collapses every
    /// input into one value up front, so there is no per-value table
    /// afterward to fall back on the way `exhausted` does -- the caller must
    /// compute `eof_line` directly from the last source's raw text before
    /// it's consumed, and pass it in.
    pub(super) fn slurp_eof(&self, eof_line: Option<usize>) -> Option<(u32, u64)> {
        if self.unopened_tail {
            return Some((self.last_src(), 0));
        }
        let line = eof_line?;
        Some((self.last_src(), line as u64))
    }
}

/// Where an evaluation's `(at ...)` marker should point.
///
/// Two shapes because the input-builtin path cannot know the answer up front.
/// `input`/`inputs` move jq's current input position *during* the evaluation
/// they are called from, and jq reports where the parser ended up rather than
/// where the value in hand came from -- oracle-verified:
/// `jq '[inputs] | .[0] | error("boom")' a b c` names **c**, not `.[0]`'s own
/// **b** (#1309, item 4).
///
/// Reading the position after evaluation returns is sound because
/// `evaluate_input_streaming` reports the same *set* of diagnostics the
/// eager `evaluate_input` it replaced did (#1653) -- its `Error`, `Break`,
/// `Halt` and `Partial` arms are mutually exclusive variants of one returned
/// value, and an uncaught control ends the evaluation, so nothing can consume
/// another document between the raise and the report.
pub(super) enum ErrorAt<'a> {
    /// A position fixed before evaluation -- every path that cannot consume
    /// input documents.
    Fixed(InputLocation),
    /// Resolved from the shared queue's live position at report time, against
    /// the file table that owns the source tags.
    Live(&'a InputLocations),
}

impl ErrorAt<'_> {
    pub(super) fn resolve(&self) -> InputLocation {
        match self {
            Self::Fixed(at) => at.clone(),
            Self::Live(locations) => match jq::current_input_location() {
                Some((src, line)) => locations.resolve(src, line),
                // Nothing has been read yet, so there is no position to name.
                None => InputLocation::unknown(),
            },
        }
    }
}

/// Replace every invalid UTF-8 sequence in a *document* with U+FFFD, the
/// way real jq does (#1247).
///
/// jq is the odd one out here: `yq` rejects a non-UTF-8 document outright
/// (see `yq_runner::yaml_validate_guard`), but jq accepts it, substitutes
/// the replacement character and exits 0 -- `{"a":"\xff\xfe"}` prints as
/// `"\u{fffd}\u{fffd}"`. succinctly used to echo the raw bytes instead,
/// which means it wrote invalid UTF-8 to stdout; the non-lazy path was
/// worse still, refusing the file with `Failed to read file` when the read
/// had in fact succeeded.
///
/// Valid input is returned untouched and unallocated -- the check is a
/// whole-input SIMD pass (~1.1 ms on 8.4 MB) and only a document that
/// actually fails it pays for a copy, via
/// [`substitute_invalid_utf8_jq_document`](succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document),
/// which scopes
/// [`substitute_invalid_utf8_jq_style`](succinctly::text::utf8::substitute_invalid_utf8_jq_style)'s
/// rule (#1617/#1717) to each JSON string the way real jq's own lexer does
/// (#1743) rather than to the whole file. Both of those carry the
/// substitution rule and the scoping rationale respectively.
///
/// Document input only, and only when `--validate` is off: the strict
/// validator has to see the original bytes, or the substitution repairs the
/// document out from under the one check that is supposed to reject it
/// (#1247). `--raw-input` gets the same substitution (jq substitutes there
/// too) via `get_inputs`' own decode; DSV input, `--arg`/`--argjson` and
/// `--rawfile` get none.
///
/// A file [`stitch_json_file_seams`] changed has its `seam` carried through the substitution
/// ([`Seam::after_substitution`], #4316); `None` for a file nothing was moved on or off.
///
/// The second value is the bytes as read when the substitution changed them (#5964): jq's parser
/// counts those, so a message that names where it stopped has to as well, and the edits that map
/// the text onto them, over which jq's reads are counted (#7934).
pub(super) fn utf8_lossy_document(
    raw: Vec<u8>,
    seam: Option<&mut Seam>,
) -> (Vec<u8>, Option<LossySource>) {
    // `is_utf8`, not `validate_utf8`: its ASCII skip is the whole-file route's (#7966).
    if succinctly::text::utf8::is_utf8(&raw) {
        return (raw, None);
    }
    let (substituted, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&raw);
    if let Some(seam) = seam {
        *seam = std::mem::take(seam).after_substitution(raw.len(), &edits);
    }
    (substituted.into_bytes(), Some(LossySource::new(raw, edits)))
}

/// What jq's parser read of each file: the bytes as they were where the invalid-UTF-8
/// substitution changed them, the file as handed over otherwise (#5964). `originals` is empty
/// when no file was substituted.
pub(super) fn parser_chunks<'a>(
    raws: &'a [Vec<u8>],
    originals: &'a [Option<LossySource>],
) -> impl Iterator<Item = &'a [u8]> {
    raws.iter().enumerate().map(move |(index, raw)| {
        originals
            .get(index)
            .and_then(Option::as_ref)
            .map_or(raw.as_slice(), |lossy| lossy.original.as_slice())
    })
}

/// A document's bytes as read, kept beside the text the invalid-UTF-8 substitution made of
/// them, so an offset in that text can be counted over the bytes jq's parser counted (#5964).
///
/// jq's parser advances its column once per byte read, and the substitution turns each run of
/// invalid bytes into one three-byte U+FFFD, so counted over the text a column is too high by
/// two for each lone invalid byte. A literal U+FFFD in the document is three bytes to jq as
/// well, so the two cannot be told apart in the text: the original has to be kept.
#[derive(Clone)]
pub(super) struct LossySource {
    pub(super) original: Vec<u8>,
    /// Where the substitution changed the document, in order (#5975): a run it replaced by one
    /// U+FFFD, however many bytes the run was (jq collapses or drops a run inside a string), and
    /// a string it rewrote whole. Between two edits the text is the document byte for byte.
    pub(super) edits: Vec<SubstitutionEdit>,
}

impl LossySource {
    /// `original`, which the substitution changed in the places `edits` name.
    pub(super) fn new(original: Vec<u8>, edits: Vec<SubstitutionEdit>) -> Self {
        Self { original, edits }
    }

    /// The offset in the original of `at` in the text; inside an edit, where its bytes start.
    pub(super) fn original_offset(&self, at: usize) -> usize {
        succinctly::jq::utf8_document::original_offset(&self.edits, at)
    }

    /// The original's bytes for `range` of the text.
    pub(super) fn bytes(&self, range: core::ops::Range<usize>) -> &[u8] {
        &self.original[self.original_offset(range.start)..self.original_offset(range.end)]
    }

    /// Whether the substitution changed any byte of `range` of the text (#7947).
    pub(super) fn changes(&self, range: core::ops::Range<usize>) -> bool {
        let first = self
            .edits
            .partition_point(|edit| edit.text.end <= range.start);
        self.edits
            .get(first)
            .is_some_and(|edit| edit.text.start < range.end)
    }
}

/// `at` moved past `range` of `text`, counted over the bytes jq read where the text is a
/// substitution of them (#5964).
pub(super) fn advance_source(
    at: (usize, usize),
    text: &[u8],
    lossy: Option<&LossySource>,
    range: core::ops::Range<usize>,
) -> (usize, usize) {
    let bytes = lossy.map_or_else(|| &text[range.clone()], |lossy| lossy.bytes(range.clone()));
    advance_position(at, bytes)
}
