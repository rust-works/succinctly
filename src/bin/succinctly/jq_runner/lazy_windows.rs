//! The lazy route's windows and batches: reading on, scanning on, and a fault in either.

use super::*;

/// The start of a stream whose front holds a byte that is not UTF-8 (#7738): the front up to its last line
/// break, as jq's substitution of its bytes makes it ([`substitute_invalid_utf8_jq_document_mapped`]), the
/// bytes that substitution was made of, and the rest of the front, which the windows read on from. `None`
/// for a front whose only failure is a character cut at its end (a read on mends it), one with no line
/// break (a window cannot start inside a line), and a source that is no stream ([`window::judge_kind`]):
/// those keep the route they had, which reads a regular file whole.
///
/// [`substitute_invalid_utf8_jq_document_mapped`]: succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped
pub(super) fn lossy_stream_front(
    bytes: &[u8],
    bom: usize,
    kind: window::SourceKind,
) -> Option<(String, LossySource, Vec<u8>)> {
    let front = &bytes[bom..];
    let invalid = std::str::from_utf8(front).is_err_and(|e| e.error_len().is_some());
    if !invalid {
        return None;
    }
    let cut = front.iter().rposition(|&b| b == b'\n')? + 1;
    if window::judge_kind(kind) != window::SourceKind::Stream {
        return None;
    }
    let raw = front[..cut].to_vec();
    let (text, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&raw);
    Some((text, LossySource::new(raw, edits), front[cut..].to_vec()))
}

/// How much of a lone source the lazy route reads at a time once it is past the front (#7023): the
/// text it holds is about this much past the documents it has handed out, and a chunk of the scan
/// ([`LAZY_CHUNK_MAX_BYTES`]) fits in it. It is the plain route's window (256 KiB since #7412, which
/// took the private memory of `reduce inputs` over 100 MB on the 7950X from 2.6 MiB to 1.3).
const LAZY_WINDOW_BYTES: usize = 1 << 18;

#[cfg(test)]
thread_local! {
    /// Test-only: [`LAZY_WINDOW_BYTES`] in its place, so a short stream is read in several windows.
    pub(super) static LAZY_WINDOW_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only: the windows [`read_lazy_window`] read, and the bytes [`slide_lazy_window`] dropped.
    pub(super) static LAZY_WINDOWS_READ: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    /// Test-only: the most text a lone source held when [`lazy_scan_on`] scanned it.
    pub(super) static LAZY_TEXT_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: the most window text, over every file, [`lazy_raw_producer_windowed`] held as it read
    /// a window (#7323).
    pub(super) static LAZY_RAW_HELD_AT_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn lazy_window_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = LAZY_WINDOW_OVERRIDE.with(std::cell::Cell::get) {
        return bytes;
    }
    // A debug build's smaller window (#7376) is this route's too; in a release build both are 256 KiB.
    LAZY_WINDOW_BYTES.min(window::window_bytes())
}

/// What [`read_lazy_window`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowRead {
    /// The text grew by whole lines and the source goes on.
    More,
    /// The text now holds the end of the source, which is all of it from the window on.
    Eof,
}

/// Reads the next window of a lone source the lazy route started on the front of (#6451, #7023) onto
/// the end of its text: at least `want` bytes, and up to a line break, or to the end of the source.
/// A window that is no more than whole lines is what lets the text before it go ([`slide_lazy_window`]):
/// the line breaks the count needs after a document are in the text, and a line is never split.
///
/// A source that turns out not to be UTF-8 becomes jq's substitution of its bytes from the window
/// on, with the end of the stream recorded from the bytes as read, exactly as [`get_inputs`] makes
/// such a stream up front: the text before is UTF-8 and ends between documents, so the substitution
/// leaves it, and the documents already read, as they were. The rest of a regular file is read then, as
/// the substitution is made over the bytes whole, and the file is not read in windows after it. A stream
/// (#7738) is substituted a window at a time instead ([`append_lossy_window`]): it may never end.
pub(super) fn read_lazy_window(
    lazy: &mut LazyJsonInputs,
    more: &mut LazyMore,
    want: usize,
) -> WindowRead {
    let Some(mut rest) = more.rest.take() else {
        return WindowRead::Eof; // patchcov: coverage tolerate-line reason="unreachable: the callers read a window only while `rest` is set"
    };
    #[cfg(test)]
    LAZY_WINDOWS_READ.with(|n| n.set((n.get().0 + 1, n.get().1)));
    // #7264: the window after a short start is read onto the text's own buffer, which has room for the
    // front and two windows (#7502), instead of a buffer of its own that is then copied: the copy
    // touched 240 KiB of fresh pages twice (60 more page faults than a start on the whole front,
    // 0.18 ms on a 1 MB file). The text moves out of its `Rc` for it and goes back.
    let mut appended = false;
    // Where the window starts in the text (#7738).
    let before = lazy.text.len();
    // Unreachable by construction as `true`: nothing but `lazy` holds the text's `Rc`. The guard keeps
    // `Rc::make_mut` below from copying the whole text should something ever hold it.
    let shared = std::rc::Rc::strong_count(&lazy.text) != 1;
    #[cfg(test)]
    if rest.windows.first_window_pending() {
        LAZY_WINDOWS_ONTO_TEXT.with(|n| {
            let (onto, shared_text) = n.get();
            n.set((
                onto + usize::from(!shared),
                shared_text + usize::from(shared),
            ));
        });
    }
    // #7260: every window is read onto the text, not only the first after a short start: a window read
    // into a buffer of its own was a block held beside the text it was copied onto (1 MiB of the
    // route's peak), and a copy of every byte of the source.
    let next = if !shared {
        let text = std::mem::take(std::rc::Rc::make_mut(&mut lazy.text)).into_bytes();
        let kept = text.len();
        match rest
            .windows
            .next_window_after(Some(want), text, report_input_read_failure)
        {
            Ok(all) => {
                match String::from_utf8(all) {
                    Ok(all) => {
                        *std::rc::Rc::make_mut(&mut lazy.text) = all;
                        appended = true;
                        Some(Vec::new())
                    }
                    // Not UTF-8: what was read after the text is handled below as any window is.
                    Err(error) => {
                        let mut all = error.into_bytes();
                        let fresh = all.split_off(kept);
                        *std::rc::Rc::make_mut(&mut lazy.text) =
                            String::from_utf8(all).expect("the text was UTF-8");
                        Some(fresh)
                    }
                }
            }
            // Nothing was added: the text is as it was.
            Err(text) => {
                *std::rc::Rc::make_mut(&mut lazy.text) =
                    String::from_utf8(text).expect("the text was UTF-8");
                None
            }
        }
    } else {
        rest.windows
            .next_window(Some(want), report_input_read_failure)
    };
    let Some(fresh) = next else {
        // An empty file of several (#7024), or one that shrank to its front while the run read it.
        return WindowRead::Eof;
    };
    let Ok(new) = std::str::from_utf8(&fresh) else {
        // #7738: a stream is not read to its end for a byte that is not UTF-8: the window is jq's
        // substitution of its bytes, appended to the text with what it was made of, and the stream goes
        // on a window at a time.
        // #7987 step 7b: so is a regular file with the reader model on, whose faults it reads from
        // the bytes as read: the rest of the file is not read for it.
        if rest.windows.is_stream() || more.model {
            append_lossy_window(lazy, more, &fresh);
            return lazy_window_read_on(more, rest);
        }
        // Not UTF-8: the rest of the source, and all of it from here, is bytes as read.
        let mut original = std::mem::take(std::rc::Rc::make_mut(&mut lazy.text)).into_bytes();
        original.extend_from_slice(&fresh);
        original.extend(rest.windows.take_rest(report_input_read_failure));
        // The strict scan reads the stream from the first document not read: the text before is
        // blanked, as it may begin inside the last document a window dropped the front of.
        more.recorded_tail = Some(lazy.dropped.count_in(EofTail::of(
            &[blank_consumed(&original, lazy.dropped, more.scanned_to).as_slice()],
            false,
            &more.seams,
            false,
        )));
        let (text, edits) =
            succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&original);
        debug_assert!(
            edits.first().is_none_or(
                |edit| edit.raw.start >= more.scanned_to && edit.text.start >= more.scanned_to
            ),
            "the substitution leaves the text already scanned as it was"
        );
        let len = original.len();
        lazy.seam = std::mem::take(&mut lazy.seam).after_substitution(len, &edits);
        more.seams = std::mem::take(&mut more.seams)
            .into_iter()
            .map(|seam| seam.after_substitution(len, &edits))
            .collect();
        lazy.lossy = Some(LossySource::new(original, edits));
        *std::rc::Rc::make_mut(&mut lazy.text) = text;
        return WindowRead::Eof;
    };
    if !appended {
        std::rc::Rc::make_mut(&mut lazy.text).push_str(new);
    }
    // #7738: a window of a stream after one that was substituted is text as read: its bytes are the
    // original's too.
    if let Some(lossy) = lazy.lossy.as_mut() {
        lossy
            .original
            .extend_from_slice(&lazy.text.as_bytes()[before..]);
    }
    lazy_window_read_on(more, rest)
}

/// What [`read_lazy_window`] answers once a window is on the text: the source goes on unless it is read.
fn lazy_window_read_on(more: &mut LazyMore, rest: LazyRest) -> WindowRead {
    if rest.windows.finished() {
        WindowRead::Eof
    } else {
        more.rest = Some(rest);
        WindowRead::More
    }
}

/// A window of a stream that is not UTF-8 (#7738): jq's substitution of its bytes is appended to the text,
/// and the bytes to what the text is a substitution of ([`LazyJsonInputs::lossy`], begun here with the text
/// before it, which is UTF-8 as read), with the edits moved to where the window falls. The window starts at
/// a line start and ends at a line break or at the end of the stream, so no character is cut across two
/// windows. The end of the stream is settled from those bytes when the scan gets there
/// ([`lossy_stream_end`]); until then nothing of the text is dropped ([`slide_lazy_window`]).
fn append_lossy_window(lazy: &mut LazyJsonInputs, more: &mut LazyMore, fresh: &[u8]) {
    let text_len = lazy.text.len();
    let lossy = lazy
        .lossy
        .get_or_insert_with(|| LossySource::new(lazy.text.as_bytes().to_vec(), Vec::new()));
    let raw_len = lossy.original.len();
    let (text, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(fresh);
    let moved: Vec<succinctly::jq::utf8_document::SubstitutionEdit> = edits
        .into_iter()
        .map(|edit| succinctly::jq::utf8_document::SubstitutionEdit {
            raw: edit.raw.start + raw_len..edit.raw.end + raw_len,
            text: edit.text.start + text_len..edit.text.end + text_len,
        })
        .collect();
    lossy.original.extend_from_slice(fresh);
    let len = lossy.original.len();
    lazy.seam = std::mem::take(&mut lazy.seam).after_substitution(len, &moved);
    more.seams = std::mem::take(&mut more.seams)
        .into_iter()
        .map(|seam| seam.after_substitution(len, &moved))
        .collect();
    lossy.edits.extend(moved);
    std::rc::Rc::make_mut(&mut lazy.text).push_str(&text);
}

/// How a stream the lazy route read in windows after a substitution ends (#7738), counted from the bytes
/// as read, as [`read_lazy_window`] counts a source it reads whole at its substitution; `None` for any other.
fn lossy_stream_end(lazy: &LazyJsonInputs, more: &LazyMore) -> Option<EofTail> {
    let lossy = lazy.lossy.as_ref()?;
    let upto = lossy.original_offset(more.scanned_to);
    Some(lazy.dropped.count_in(EofTail::of(
        &[blank_consumed(&lossy.original, lazy.dropped, upto).as_slice()],
        false,
        &more.seams,
        false,
    )))
}

/// `bytes`, the text a source read in windows holds (#7023, #7024), with what comes before `upto` (the
/// first document not yet read, or where the eager reader takes the stream from) blanked out when the
/// front of the text has been dropped: a window starts at
/// the line the last document read ended on, which may be inside it (`2]` of `[1,\n2]`), and the
/// strict scan that settles how the stream ends would read that as a fault. Offsets and line
/// breaks are unchanged.
fn blank_consumed(bytes: &[u8], dropped: DroppedText, upto: usize) -> Vec<u8> {
    let mut blanked = bytes.to_vec();
    if dropped.bytes > 0 {
        // The line breaks stay: the end of the stream counts them, and where its last line starts.
        let upto = upto.min(blanked.len());
        for byte in &mut blanked[..upto] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    blanked
}

/// Reads what is left of the source, for a fault: the eager reader that takes the stream from the end
/// of the last good document reads the stream to its end (#7023).
pub(super) fn read_lazy_rest(lazy: &mut LazyJsonInputs, more: &mut LazyMore) {
    while read_lazy_window(lazy, more, lazy_window_bytes()) == WindowRead::More {}
}

/// Drops the text of a source read in windows (a lone one, #7023, or one of several files, #7024) that
/// the documents handed out are over: up to the start of the line the producer's counter stands in,
/// which keeps every count the next documents need. The counter is moved with the text; the line
/// breaks and bytes dropped are kept in `lazy.dropped`.
fn slide_lazy_window(
    lazy: &mut LazyJsonInputs,
    more: &mut LazyMore,
    lines: &mut Option<LinePlace>,
) {
    // Nothing read yet: one of several files read a window at a time starts on no text (#7024).
    let Some(place) = lines.as_ref() else {
        return;
    };
    // #7738: a stream read on after a substitution keeps its text, which the bytes it is a
    // substitution of are offsets into. #7987 step 7b: with the reader model on, those are dropped
    // with it ([`drop_lossy_front`]), so a stream or file with invalid UTF-8 holds a window too.
    if lazy.lossy.is_some() && !more.model {
        return;
    }
    // Cheap to keep a little: dropping moves what is left, so it waits for a block's worth.
    let mut drop = place.line_start().min(more.scanned_to);
    // #7987 step 7b: not past the last sync point among the documents handed out (the counter's line
    // start can be inside a document over several lines), so a fault before the next one finds a place
    // to enter the model at in the text.
    if let Some(sync) = more.sync_before.filter(|_| more.model) {
        drop = drop.min(sync);
    }
    if drop == 0 || drop < lazy_window_bytes() / 4 || drop >= more.scanned_to {
        return;
    }
    // The bytes as read the drop takes; `None` when it would cut a substituted run.
    let Some(read_drop) = lazy
        .lossy
        .as_mut()
        .map_or(Some(drop), |lossy| drop_lossy_front(lossy, drop))
    else {
        return;
    };
    #[cfg(test)]
    LAZY_WINDOWS_READ.with(|n| n.set((n.get().0, n.get().1 + drop)));
    // #7480: the bytes an earlier file's cut document moved onto the front go with the first drop (the
    // counter's line start is never before them); their line breaks are jq's input's, not the file's.
    // The counter starts its line at their end, which is no line start in jq's input (the cut document
    // goes on there), so the text waits for a line break of the file's own: a window starts at a line
    // start, which is what `DroppedText` counts it from.
    if lazy.seam.base > 0 && drop <= lazy.seam.base {
        return;
    }
    let moved = lazy.seam.base.min(drop);
    // Every line break before the counter's line start is before its position, and counted; a drop
    // short of that line start (the sync point above) leaves the ones after it in the text.
    let kept_newlines = if drop < place.line_start() {
        count_newlines(&lazy.text.as_bytes()[drop..place.pos])
    } else {
        0
    };
    lazy.dropped = DroppedText {
        bytes: lazy.dropped.bytes + drop,
        newlines: place.newlines_before() - kept_newlines,
        moved_newlines: lazy.dropped.moved_newlines
            + count_newlines(&lazy.text.as_bytes()[..moved]),
        own_read: lazy.dropped.own_read + read_drop - moved,
    };
    std::rc::Rc::make_mut(&mut lazy.text).drain(..drop);
    more.scanned_to -= drop;
    more.last_span = more
        .last_span
        .map(|(first, end)| (first, end.saturating_sub(drop)));
    more.sync_before = more.sync_before.and_then(|at| at.checked_sub(drop));
    lazy.seam = std::mem::take(&mut lazy.seam).after_front_dropped(drop);
    more.seams = std::mem::take(&mut more.seams)
        .into_iter()
        .map(|seam| seam.after_front_dropped(drop))
        .collect();
    *lines = lines.take().map(|place| {
        let mut place = place.after_dropping(drop);
        place.seam = std::mem::take(&mut place.seam).after_front_dropped(drop);
        place
    });
}

/// Drops the first `drop` bytes of the text `lossy` is a substitution of from it (#7987 step 7b): the
/// bytes they were made of, and the edits before them, with the rest moved back. Answers how many bytes
/// as read went, or `None` (and nothing is dropped) when `drop` is inside a substituted run.
fn drop_lossy_front(lossy: &mut LossySource, drop: usize) -> Option<usize> {
    let first = lossy.edits.partition_point(|edit| edit.text.end <= drop);
    if lossy
        .edits
        .get(first)
        .is_some_and(|edit| edit.text.start < drop)
    {
        return None;
    }
    let read_drop = lossy.original_offset(drop);
    lossy.original.drain(..read_drop);
    lossy.edits.drain(..first);
    for edit in &mut lossy.edits {
        edit.raw = edit.raw.start - read_drop..edit.raw.end - read_drop;
        edit.text = edit.text.start - drop..edit.text.end - drop;
    }
    Some(read_drop)
}

/// The first chunk of a lazy stream covers about this much text, and each chunk after it twice the
/// one before up to [`LAZY_CHUNK_MAX_BYTES`], so a program that stops early (`first(inputs)`)
/// scans little more than it reads (#5856).
///
/// It is small because the scan checks every document of the chunk (two parsers run against each
/// other, about 3,600 instructions per 85-byte record) before the first is read: a 64 KiB first chunk
/// was 2.9 M of the 3.9 M instructions of `-n 'first(inputs)|.id'` over a file, where the whole of
/// `-n 1` is 1.1 M (#7264).
pub(super) const LAZY_CHUNK_FIRST_BYTES: usize = 1 << 12;

/// The most text a chunk of a lazy stream covers, past its first document: a window
/// ([`LAZY_WINDOW_BYTES`], #7412). It was 512 KiB, half the 1 MiB window; half the 256 KiB one slid the
/// text after every chunk, which copied 4.1 bytes for every byte of a 10 MB `reduce inputs` where
/// 512 KiB chunks had copied 2.7 (+1.0% instructions on the 7950X), and a window's chunk copies less
/// than either (-0.3%) for 0.1 MiB more text.
pub(super) const LAZY_CHUNK_MAX_BYTES: usize = 1 << 18;

/// How many doublings take [`LAZY_CHUNK_FIRST_BYTES`] to [`LAZY_CHUNK_MAX_BYTES`].
const LAZY_CHUNK_DOUBLINGS: u32 =
    LAZY_CHUNK_MAX_BYTES.trailing_zeros() - LAZY_CHUNK_FIRST_BYTES.trailing_zeros();

const _: () = assert!(
    LAZY_CHUNK_FIRST_BYTES.is_power_of_two()
        && LAZY_CHUNK_MAX_BYTES.is_power_of_two()
        && LAZY_CHUNK_FIRST_BYTES <= LAZY_CHUNK_MAX_BYTES
        // The first chunk stays small: that is what #7264 is for.
        && LAZY_CHUNK_FIRST_BYTES <= 4096
);

#[cfg(test)]
thread_local! {
    /// Test-only: the size of every chunk, in place of the doubling from
    /// [`LAZY_CHUNK_FIRST_BYTES`], so short streams are scanned in several (#5856).
    pub(super) static LAZY_CHUNK_BYTES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only: the chunks [`lazy_scan_on`] scanned, and how many of them ended at a fault.
    pub(super) static LAZY_CHUNKS_SCANNED: std::cell::Cell<(usize, usize)> =
        const { std::cell::Cell::new((0, 0)) };
    /// Test-only: the bytes [`lazy_json_scan_chunk`] has scanned, to the end of each chunk's last
    /// document (#6455).
    pub(super) static LAZY_BYTES_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The budget of the `index`th chunk of a stream (0 is the first).
pub(super) fn lazy_chunk_budget(index: usize) -> usize {
    #[cfg(test)]
    if let Some(bytes) = LAZY_CHUNK_BYTES.with(std::cell::Cell::get) {
        return bytes;
    }
    // The first chunk doubled `LAZY_CHUNK_DOUBLINGS` times is the cap, so the shift cannot overflow.
    (LAZY_CHUNK_FIRST_BYTES << index.min(LAZY_CHUNK_DOUBLINGS as usize)).min(LAZY_CHUNK_MAX_BYTES)
}

/// The text a batch's index covers is at most this long, past its first document (#5854): a window
/// ([`LAZY_WINDOW_BYTES`]), as it was of the 1 MiB window before #7412.
pub(super) const LAZY_BATCH_MAX_BYTES: usize = 1 << 18;

/// The first batch of a stream covers about this much text, and each batch after it twice the
/// one before up to [`LAZY_BATCH_MAX_BYTES`], so a program that stops after a few documents
/// (`first(inputs)`) indexes little more than they hold.
pub(super) const LAZY_BATCH_FIRST_BYTES: usize = 1 << 14;

/// A run of consecutive documents of a [`LazyJsonInputs`] stream, `spans[first..end]`, read
/// through one index in place of an index per document (#5854): building and dropping an index
/// of its own is most of what converting a small document costs.
pub(super) struct LazyBatch {
    pub(super) first: usize,
    pub(super) end: usize,
    /// `None` when the run is a single document, which an index of its own serves as well, when
    /// two of its documents touch with nothing between them, or when the index does not hold
    /// exactly the documents the spans name: the run is then converted a document at a time, and
    /// the producer does not try this run again.
    pub(super) indexed: Option<LazyIndexed>,
}

pub(super) struct LazyIndexed {
    pub(super) index: JsonIndex,
    /// Where the batch's text starts in the stream's text (the index's offset 0), and ends.
    pub(super) text_start: usize,
    pub(super) text_end: usize,
    /// The BP position of each document's root, in document order.
    roots: Vec<usize>,
}

impl LazyBatch {
    /// The batch that starts at `spans[first]` and takes documents while their text stays within
    /// `max_bytes` of the first's start (the first always goes in).
    pub(super) fn build(
        text: &[u8],
        spans: &[(usize, usize)],
        first: usize,
        max_bytes: usize,
    ) -> Self {
        let text_start = spans[first].0;
        let mut end = first + 1;
        while end < spans.len() && spans[end].1 - text_start <= max_bytes {
            end += 1;
        }
        // Only documents with something between them: the index of two touching tokens
        // (`1"b"`) is not the same on every architecture, and a stream like that is not one
        // the batching exists for.
        let separated = spans[first..end].windows(2).all(|w| w[0].1 < w[1].0);
        let indexed = (end - first >= 2 && separated)
            .then(|| {
                let text_end = spans[end - 1].1;
                let covered = &text[text_start..text_end];
                let index = JsonIndex::build(covered);
                let mut roots = Vec::with_capacity(end - first);
                let mut at = Some(index.root(covered));
                while let Some(cursor) = at {
                    roots.push(cursor.bp_position());
                    at = cursor.next_sibling();
                }
                // Serde and the splitter agreed on every span, so a clean stream has one root
                // per span.
                (roots.len() == end - first).then_some(LazyIndexed {
                    index,
                    text_start,
                    text_end,
                    roots,
                })
            })
            .flatten();
        Self {
            first,
            end,
            indexed,
        }
    }

    /// Primary-route batch builder: extends [`Self::build`] with exact per-span
    /// root-position verification and a single batch-wide BP depth check.
    ///
    /// Falls back to per-document indexing (`indexed: None`) if any span fails
    /// alignment or if the batch's balanced-parentheses excess exceeds half of
    /// [`jq::JQ_MAX_PARSING_DEPTH`], so any document deep enough to approach jq's
    /// parse-depth limit takes the per-document `jq_input_depth_fault` path and
    /// reports its exact stream position.
    pub(super) fn build_primary(
        text: &[u8],
        spans: &[(usize, usize)],
        first: usize,
        max_bytes: usize,
    ) -> Self {
        let mut batch = Self::build(text, spans, first, max_bytes);
        if let Some(indexed) = &batch.indexed {
            let covered = &text[indexed.text_start..indexed.text_end];
            let aligned = indexed.roots.iter().enumerate().all(|(i, &bp_pos)| {
                let cursor = JsonCursor::from_bp_position(&indexed.index, covered, bp_pos);
                cursor.text_position() == Some(spans[first + i].0 - indexed.text_start)
            });
            let depth_ok = aligned
                && !indexed
                    .index
                    .bp()
                    .max_excess_exceeds(jq::JQ_MAX_PARSING_DEPTH / 2);
            if !depth_ok {
                batch.indexed = None;
            }
        }
        batch
    }

    /// Root cursor for `spans[at]` inside this batch's shared index, or `None`
    /// when this batch has no shared index.
    #[inline]
    pub(super) fn root_cursor<'a>(&'a self, text: &'a [u8], at: usize) -> Option<JsonCursor<'a>> {
        let indexed = self.indexed.as_ref()?;
        Some(JsonCursor::from_bp_position(
            &indexed.index,
            &text[indexed.text_start..indexed.text_end],
            indexed.roots[at - self.first],
        ))
    }

    /// The document `spans[at]`, which this batch covers, converted as
    /// [`Delimiters::SerdeValidated`] converts a document indexed on its own; `None` when the
    /// batch has no index of its own.
    pub(super) fn document(
        &self,
        text: &[u8],
        spans: &[(usize, usize)],
        at: usize,
    ) -> Option<core::result::Result<OwnedValue, EvalError>> {
        let indexed = self.indexed.as_ref()?;
        let cursor = JsonCursor::from_bp_position(
            &indexed.index,
            &text[indexed.text_start..indexed.text_end],
            indexed.roots[at - self.first],
        );
        debug_assert_eq!(
            cursor
                .text_range()
                .map(|(from, to)| (from + indexed.text_start, to + indexed.text_start)),
            Some(spans[at]),
            "the batch's root is the document the span names"
        );
        let (start, end) = spans[at];
        Some(serde_validated_value(&cursor, &text[start..end]))
    }
}

/// The producer the `input` queue pulls a [`LazyJsonInputs`] stream's documents from (#5661):
/// each read converts the next document and counts its line, one forward pass over the text in
/// all, and the read after the last answers the end of the stream at `exhausted`.
/// The producer the `input` queue pulls a [`LazyJsonInputs`] stream's documents from, for a stream
/// that may have turned malformed after its lazy start (#5853): once
/// every lazy document has been read, `tail` (the documents and parse errors the eager route read
/// after them, in order) is handed out, and then the end of the stream.
///
/// `sources` are the files of the stream in order (#5857), each with its own line count and source
/// tag. A source's text is dropped with its last document.
pub(super) fn lazy_json_producer_then(
    sources: std::collections::VecDeque<LazyJsonInputs>,
    mut tail: Box<dyn Iterator<Item = jq::ProducedInput>>,
    mut exhausted: Option<(u32, u64)>,
) -> jq::InputProducer {
    // A source with no documents (a file of white space) has nothing to hand out, and is kept for
    // the eager reader an earlier file's fault hands the stream to (#6455).
    let mut sources = sources;
    let mut cursor = LazyCursor::default();
    // #7987 step 7b: what jq's reader model carries from one fault it read to the next, and what it
    // read there that is not handed out yet.
    let mut carry = model_lazy::Carry::default();
    Box::new(move || {
        loop {
            let Some((lazy, later)) = sources.make_contiguous().split_first_mut() else {
                return tail.next().unwrap_or(jq::ProducedInput::End(exhausted));
            };
            // Every document scanned so far is read: scan the next chunk (#5856).
            if cursor.next < lazy.spans.len() {
                break;
            }
            // The model's answers come after the documents the scan found before its entry.
            if let Some(item) = carry.pending.pop_front() {
                return item;
            }
            let handed_off = lazy_scan_on(
                lazy,
                later,
                &mut tail,
                &mut exhausted,
                &mut cursor.lines,
                &mut carry,
            );
            // The documents read are forgotten, so the spans held are a chunk's, not the stream's.
            cursor.next = 0;
            cursor.batch = None;
            let finished = lazy.spans.is_empty() && lazy.more.is_none() && carry.pending.is_empty();
            if handed_off {
                // The eager reader holds every file after this one now.
                sources.truncate(1);
            }
            if finished {
                pop_finished_source_carrying(&mut sources, &mut carry);
                cursor = LazyCursor::default();
            }
        }
        let Some(lazy) = sources.front() else {
            return tail.next().unwrap_or(jq::ProducedInput::End(exhausted));
        };
        let bytes = lazy.text.as_bytes();
        let (start, end) = lazy.spans[cursor.next];
        // #6110: a document of plain RFC 8259 text is read in one pass, without the batch's index;
        // the batch is built when a document is not, and serves the documents it covers, so a
        // declined document is not parsed twice and a run of them reads as it did.
        let batched = cursor.batch.as_ref().is_some_and(|b| cursor.next < b.end);
        let capacity = cursor.siblings.capacity();
        let plain = if batched {
            None
        } else {
            lazy.text
                .get(start..end)
                .and_then(|text| jq::parse_plain_sized(text, capacity))
        };
        if let Some(value) = &plain {
            let members = match value {
                OwnedValue::Object(map) => Some(map.len()),
                _ => None,
            };
            cursor.siblings.push(members, capacity);
        }
        if plain.is_none() && !batched {
            cursor.batch = Some(LazyBatch::build(
                bytes,
                &lazy.spans,
                cursor.next,
                cursor.batch_bytes,
            ));
            cursor.batch_bytes = (cursor.batch_bytes * 2).min(LAZY_BATCH_MAX_BYTES);
        }
        let at = cursor.next;
        cursor.next += 1;
        let place = cursor
            .lines
            .take()
            .unwrap_or_else(|| LineCounter::at_seam(bytes, lazy.seam.clone()).place());
        // #7934: over the bytes jq read where the text is a substitution of them.
        let mut counter = LineCounter::resume(bytes, &place).reading(lazy.lossy.as_ref());
        let line = counter.read_end_line(end);
        cursor.lines = Some(counter.place());
        debug_assert!(
            json_depth_at_most(&bytes[start..end], LAZY_JSON_MAX_DEPTH),
            "a lazily converted document is within the depth the route admits"
        );
        // Serde accepted the span as a whole value and its depth is bounded
        // (`lazy_json_scan_chunk`), so it is the conversion the eager route made, minus
        // a position only a depth error would have read.
        let converted = match plain {
            Some(value) => Ok(value),
            None => cursor
                .batch
                .as_ref()
                .and_then(|batch| batch.document(bytes, &lazy.spans, at))
                .unwrap_or_else(|| stream_document_validated(&bytes[start..end], None, &[], 0)),
        };
        // In 64 bits, as `InputLocations::push` keeps the eager route's lines (#7472).
        let produced = jq::ProducedInput::converted(converted, lazy.source, line as u64);
        if cursor.next == lazy.spans.len() && lazy.more.is_none() && carry.pending.is_empty() {
            // The source's text goes with its last document, not with the read past it; the next
            // source starts its own count.
            pop_finished_source_carrying(&mut sources, &mut carry);
            cursor = LazyCursor::default();
        }
        produced
    })
}

/// Drops the source the producer has read every document of, and counts where the next one starts
/// in jq's input from it (#5497, #6455): over the text it holds, from where that starts, past what a
/// window dropped (#7024).
fn pop_finished_source(sources: &mut std::collections::VecDeque<LazyJsonInputs>) {
    let Some(done) = sources.pop_front() else {
        return; // patchcov: coverage tolerate-line reason="unreachable: called with the source just read at the front"
    };
    if let Some(next) = sources.front_mut() {
        next.file_start = advance_position(
            done.dropped.window_start(done.file_start),
            done.text.as_bytes(),
        );
    }
}

/// [`pop_finished_source`] where jq's reader model reads the faults (#7987 step 7b): where the model
/// handed back in the source done goes with it, and jq's parser's column at the source's end is
/// carried on to the next file ([`model_lazy::Carry::columns`]) while the parser counts no line break:
/// a fault that dropped the rest of a read left it off the stream's.
fn pop_finished_source_carrying(
    sources: &mut std::collections::VecDeque<LazyJsonInputs>,
    carry: &mut model_lazy::Carry,
) {
    // jq's parser's column at the end of the source done, when the model handed back on its last line.
    let end_column = carry.at.take().and_then(|(at, state)| {
        let done = sources.front()?;
        let counted = lazy_text_view(done, true).columns_from(at)?;
        Some(state.parser.column + counted)
    });
    pop_finished_source(sources);
    let Some(next) = sources.front() else {
        carry.columns = None;
        return;
    };
    let (line, column) = next.file_start;
    carry.columns = match end_column {
        Some(parsed) => Some(((line, column), parsed)),
        // A file the model did not read on the same line: its bytes are counted in both columns.
        None => carry
            .columns
            .filter(|&((on, from), _)| on == line && from <= column)
            .map(|((_, from), parsed)| ((line, column), parsed + (column - from))),
    };
}

/// Scans the next chunk of a lazy stream (#5856): its documents replace `lazy.spans`. At the end of
/// the text the end of the stream is settled (`exhausted`); at a fault the eager reader reads the
/// rest from the end of the last document read, and the documents and parse errors it finds are
/// queued in `tail`, exactly as [`get_inputs`] queues them for a fault it finds up front.
///
/// `later` are the files after this one (#6455). With any, the end of this text is not the
/// stream's: the next file reads on from it, and a fault, or a number or literal this file ends in
/// (the next file's first byte may go on with it, #4305), hands this file's rest and every later
/// file to the eager reader ([`hand_off_later_sources`]). Answers whether it did.
///
/// `lines` is the producer's line counter, where it stands in `lazy.text`. A lone source read in
/// windows (#7023) has the text the documents read are over dropped before the next window is read,
/// and the counter is moved with it.
pub(super) fn lazy_scan_on(
    lazy: &mut LazyJsonInputs,
    later: &mut [LazyJsonInputs],
    tail: &mut Box<dyn Iterator<Item = jq::ProducedInput>>,
    exhausted: &mut Option<(u32, u64)>,
    lines: &mut Option<LinePlace>,
    carry: &mut model_lazy::Carry,
) -> bool {
    let Some(mut more) = lazy.more.take() else {
        lazy.spans.clear();
        return false;
    };
    if let Some(&(start, end)) = lazy.spans.last() {
        more.last_span = Some((lazy.text.as_bytes()[start], end));
        // #7987 step 7b: the last sync point among them, for a fault met before the next newline.
        if more.model {
            let from = lazy.spans[0].0;
            if let Some(newline) =
                model_window::newline_between_values(lazy.text.as_bytes(), from, end, &lazy.spans)
            {
                more.sync_before = Some(newline + 1);
            }
        }
    }
    lazy.spans.clear();
    // #6451, #7023: the text after the front of a lone source is read a window at a time, when the
    // scan gets to it, and the text before the documents read goes.
    if more.rest.is_some() {
        slide_lazy_window(lazy, &mut more, lines);
    }
    let mut chunk;
    let mut read_on = false;
    // #7024: one of several files read in windows starts its scan on its first window, where the first
    // chunk's test for a text of white space alone (which is no lazy stream) is not this source's: white
    // space is read past, and a file of nothing else holds no document, as a blank file of several holds
    // none on the route that reads them whole.
    let starts_on_a_window = more.rest.is_some() && more.scanned_to == 0;
    // #7812: jq's parser over the value a stream is read on for, once it is long ([`open_value_faults`]).
    let mut open_check: Option<OpenValueCheck> = None;
    loop {
        if more.rest.is_some() {
            let ahead = lazy.text.len() - more.scanned_to;
            // The front of a source ends where its read did, mid-line: a scan reads the line
            // breaks after a document to count its line, so the text ends at one.
            if read_on || ahead < lazy_window_bytes() || !lazy.text.ends_with('\n') {
                // Twice what is held past the documents when a document did not fit (it is read
                // to the end of the source once the scan has had to ask for several windows).
                let want = if read_on {
                    ahead.max(lazy_window_bytes())
                } else {
                    lazy_window_bytes()
                };
                read_lazy_window(lazy, &mut more, want);
            }
        }
        #[cfg(test)]
        LAZY_TEXT_PEAK.with(|n| n.set(n.get().max(lazy.text.len())));
        chunk = if starts_on_a_window
            && lazy
                .text
                .bytes()
                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            LazyChunk {
                spans: Vec::new(),
                end: ChunkEnd::Done,
                open_tail: false,
            }
        } else {
            lazy_json_scan_chunk(&lazy.text, more.scanned_to, lazy_chunk_budget(more.chunks))
        };
        if more.rest.is_none() {
            break;
        }
        // The text goes on: the end of what was read is no end of the stream, and a container or
        // string open at it may be finished by the next window.
        match chunk.end {
            ChunkEnd::Done if chunk.spans.is_empty() => read_on = true,
            ChunkEnd::Done => {
                chunk.end = ChunkEnd::More;
                break;
            }
            // #7812: a stream is read on for an open value only while jq's parser holds it open: a
            // fault inside it ends the read there, as jq reports it.
            ChunkEnd::Fault
                if chunk.open_tail
                    && later.is_empty()
                    && open_value_faults(lazy, &mut more, &chunk, &mut open_check) =>
            {
                chunk.open_tail = false;
                break;
            }
            ChunkEnd::Fault if chunk.open_tail => read_on = true,
            ChunkEnd::More | ChunkEnd::Fault => break,
        }
    }
    // A fault hands the stream to the eager reader, which reads it to its end. #7738: a lone stream
    // is not read to its end for it (it may never end): the eager reader reads what has been read, up
    // to the fault, and the rest only when the program asks past it ([`fault_tail`]).
    let stream_fault = chunk.end == ChunkEnd::Fault
        && later.is_empty()
        && more
            .rest
            .as_mut()
            .is_some_and(|rest| rest.windows.is_stream());
    // #7987 step 7b: jq's reader model reads the fault, from the last sync point before it to the next
    // one after, and the scan goes on from there: the rest of the source is not read for it.
    let by_model = more.model && chunk.end == ChunkEnd::Fault;
    if chunk.end == ChunkEnd::Fault && more.rest.is_some() && !stream_fault && !by_model {
        read_lazy_rest(lazy, &mut more);
    }
    more.chunks += 1;
    #[cfg(test)]
    LAZY_CHUNKS_SCANNED.with(|n| {
        let (chunks, faults) = n.get();
        n.set((
            chunks + 1,
            faults + usize::from(chunk.end == ChunkEnd::Fault),
        ));
    });
    // At a fault the chunk's documents before it are still read lazily, and the eager reader takes
    // the stream from the end of the last of them (a number or literal directly before the fault
    // is left to it, `lazy_json_scan_chunk`).
    lazy.spans.extend(chunk.spans);
    let bare_end = !later.is_empty()
        && chunk.end == ChunkEnd::Done
        && lazy.spans.last().is_some_and(|&(start, end)| {
            end == lazy.text.len() && !matches!(lazy.text.as_bytes()[start], b'{' | b'[' | b'"')
        });
    let bare = if bare_end { lazy.spans.pop() } else { None };
    let end_of_last = lazy.spans.last().map_or(more.scanned_to, |&(_, end)| end);
    if !later.is_empty() && (chunk.end == ChunkEnd::Fault || bare_end) {
        // #7480: a document this file ends inside, or a number or literal it ends in, goes on in the
        // next file, which reads on from it lazily: the stitch the eager reader would make, made here
        // for this file's end alone. Only a fault no later byte can mend hands the stream over.
        let cut = match bare {
            Some((start, _)) => Some((start, Vec::new())),
            None if chunk.open_tail => cut_document_start(&lazy.text, end_of_last),
            None => None,
        };
        if let Some((start, before)) = cut.filter(|_| !lazy.stitched && lazy.lossy.is_none()) {
            lazy.spans.extend(before);
            carry_cut_document(lazy, start, &mut later[0], lines, more.last_source);
            return false;
        }
        if by_model {
            match lazy_fault_by_model(lazy, &mut more, end_of_last, carry, exhausted) {
                Some(true) => {
                    lazy.more = Some(more);
                    return false;
                }
                // patchcov: coverage tolerate-line reason="unreachable: the end of input is in the last file, which has no file after it"
                Some(false) => return false,
                // The region runs on into the next file: the eager reader reads the stream.
                None => read_lazy_rest(lazy, &mut more),
            }
        }
        let (handed, end) = hand_off_later_sources(lazy, end_of_last, later, more.last_source);
        *tail = handed;
        *exhausted = end;
        return true;
    }
    if by_model {
        match lazy_fault_by_model(lazy, &mut more, end_of_last, carry, exhausted) {
            Some(true) => {
                lazy.more = Some(more);
                return false;
            }
            Some(false) => return false,
            None if !stream_fault => {
                #[cfg(test)]
                LAST_SOURCE_DECLINES.with(|n| n.set(n.get() + 1));
                read_lazy_rest(lazy, &mut more);
            }
            None => {}
        }
    }
    let settled = |tail: EofTail| (!tail.unknown).then_some((more.last_source, tail.newlines));
    match chunk.end {
        ChunkEnd::More => {
            more.scanned_to = end_of_last;
            lazy.more = Some(more);
        }
        // The next file reads on from the end of this one.
        ChunkEnd::Done if !later.is_empty() => {}
        ChunkEnd::Done => {
            let bytes = lazy.text.as_bytes();
            let last = lazy
                .spans
                .last()
                .map(|&(start, end)| (bytes[start], end))
                .or(more.last_span);
            let recorded = more.recorded_tail.or_else(|| lossy_stream_end(lazy, &more));
            *exhausted = settled(recorded.unwrap_or_else(|| {
                // A lone file has no seam; the last of several starts its lines after the bytes
                // the stitch moved onto it (#6450).
                lazy.dropped
                    .count_in(EofTail::of_clean_text(bytes, last, lazy.seam.base))
            }));
        }
        ChunkEnd::Fault if stream_fault => {
            let (items, _) = fault_tail(lazy, &more, end_of_last);
            // The items up to the first parse error are the ones jq's reader hands out from the text
            // read: the fault is one no later byte changes (`lazy_json_scan_chunk`). A tail with no
            // error is not one this stops early for.
            let mut items: Vec<jq::ProducedInput> = items.collect();
            match items
                .iter()
                .position(|item| matches!(item, jq::ProducedInput::Error(..)))
            {
                Some(first) => {
                    items.truncate(first + 1);
                    let after = items.len();
                    let mut rest_of = LazyAfterFault::new(lazy, more, end_of_last, after);
                    *tail = Box::new(
                        items
                            .into_iter()
                            .chain(std::iter::from_fn(move || rest_of.next_item())),
                    );
                }
                // patchcov: coverage tolerate reason="defensive: the scan's fault is a parse error the eager reader meets in the same text"
                None => {
                    read_lazy_rest(lazy, &mut more);
                    let (items, end) = fault_tail(lazy, &more, end_of_last);
                    *tail = items;
                    *exhausted = end;
                } // patchcov: coverage end
            }
        }
        ChunkEnd::Fault => {
            let (items, end) = fault_tail(lazy, &more, end_of_last);
            *tail = items;
            *exhausted = end;
        }
    }
    false
}

/// A source read a window at a time, as jq's reader model reads a region of it (#7987 step 7b).
struct LazyRegionHeld<'a> {
    pub(super) lazy: &'a mut LazyJsonInputs,
    pub(super) more: &'a mut LazyMore,
}

/// The text of a lazy source as jq's reader model reads it (#7987 step 7b); `read_whole` when no
/// window of the source is left to read.
fn lazy_text_view(lazy: &LazyJsonInputs, read_whole: bool) -> model_lazy::TextView<'_> {
    // The file offset as read of the text's first byte of the file's own: the mark jq's first read
    // held, and the file's own bytes the windows dropped.
    let front = lazy.seam.lead + lazy.dropped.own_read;
    model_lazy::TextView {
        text: lazy.text.as_bytes(),
        lossy: lazy.lossy.as_ref(),
        base: lazy.seam.base.min(lazy.text.len()),
        front,
        // The mark is before the text only while nothing of the file was dropped.
        lead: if front == lazy.seam.lead {
            lazy.seam.lead
        } else {
            0
        },
        // Bytes moved off the end onto the next file are this file's, which the text no longer
        // holds.
        to_end: read_whole && lazy.seam.moved_len == 0,
    }
}

impl model_lazy::LazyHeld for LazyRegionHeld<'_> {
    fn view(&self) -> model_lazy::TextView<'_> {
        lazy_text_view(self.lazy, self.more.rest.is_none())
    }

    fn read_on(&mut self) -> bool {
        if self.more.rest.is_none() {
            return false;
        }
        read_lazy_window(self.lazy, self.more, lazy_window_bytes());
        true
    }
}

/// jq's reader model reads the fault a lazy source's scan stopped at (#7987 step 7b,
/// [`model_lazy`]): entered at the last sync point before the value the scan stopped in (which starts
/// at the first byte from `end_of_last` that is not white space), it reads to the first sync point
/// past that byte, and its answers are queued in `carry` after the documents the scan found before
/// the entry, which `lazy.spans` keeps. `Some(true)` when it handed back (the scan goes on from
/// `more.scanned_to`), `Some(false)` when it read to the end of the input (`exhausted` is settled),
/// and `None` when it was not entered or needed a read of another file: nothing was handed out, and
/// the caller reads the fault as before.
#[cold]
#[inline(never)]
pub(super) fn lazy_fault_by_model(
    lazy: &mut LazyJsonInputs,
    more: &mut LazyMore,
    end_of_last: usize,
    carry: &mut model_lazy::Carry,
    exhausted: &mut Option<(u32, u64)>,
) -> Option<bool> {
    let text = lazy.text.as_bytes();
    let base = lazy.seam.base.min(text.len());
    let end_of_last = end_of_last.min(text.len());
    let fault_from = text[end_of_last..]
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(text.len(), |at| end_of_last + at);
    // A fault in the bytes an earlier file's cut document moved onto this one: its sync point is in
    // that file, whose text is gone.
    if fault_from < base {
        return None;
    }
    let file = lazy.source as usize;
    let dropped = lazy.dropped;
    let seed = line_seed();
    // The file's own line breaks before the text, and the 1-based stream line the text starts on.
    let (own_before, line0) = if dropped.bytes == 0 {
        (0, lazy.file_start.0)
    } else {
        (
            dropped.newlines.saturating_sub(seed),
            dropped.window_start(lazy.file_start).0.saturating_sub(seed),
        )
    };
    let held = LazyRegionHeld {
        lazy: &mut *lazy,
        more: &mut *more,
    };
    let view = model_lazy::LazyHeld::view(&held);
    let text = view.text;
    // The documents handed out end by `handed`: the entry is after them, or they are dropped.
    let handed = held.more.last_span.map_or(0, |(_, end)| end);
    let carried = carry
        .at
        .filter(|&(at, _)| at >= view.front)
        .map(|(at, state)| (view.text_offset(at), state))
        .filter(|&(at, _)| at <= fault_from);
    let low = base.max(handed).max(carried.map_or(0, |(at, _)| at));
    let newline = model_window::newline_between_values(text, low, fault_from, &held.lazy.spans);
    // The last sync point before the fault: a line start after the documents handed out, where the
    // model last handed back, a line start among the documents handed out, or the file's front.
    let line_start = newline.map(|newline| newline + 1).or_else(|| {
        held.more
            .sync_before
            .filter(|&at| at >= base && at <= fault_from && carried.is_none_or(|(c, _)| at > c))
    });
    let at_line = |entry: usize| {
        model_lazy::at_line_start(
            file,
            view.file_offset(entry),
            own_before + count_newlines(&text[base..entry]),
            line0 + count_newlines(&text[..entry]) - 1,
            carry.lag,
        )
    };
    let (entry, state, front) = match (line_start, carried) {
        (Some(entry), Some((at, state))) if entry <= at => (at, state, false),
        (Some(entry), _) => (entry, at_line(entry), false),
        (None, Some((at, state))) => (at, state, false),
        (None, None) if dropped.bytes == 0 && base == 0 => {
            let (line, column) = held.lazy.file_start;
            let front = (line, column) == StreamOrigin::ALONE.file;
            let parsed = carry
                .columns
                .filter(|&(at, _)| at == (line, column))
                .map_or(column, |(_, parsed)| parsed);
            let state = model_lazy::at_file_start(file, line, parsed, front, carry.lag);
            (0, state, front)
        }
        // No sync point the text holds: the eager reader reads the fault.
        (None, None) => return None,
    };
    let region = model_lazy::Entry {
        state,
        file,
        files: held.more.last_source as usize + 1,
        front,
        drop_through: view.file_offset(entry.max(handed.min(fault_from))),
        past: view.file_offset(fault_from),
    };
    #[cfg(test)]
    LAZY_MODEL_REGIONS.with(|n| n.set(n.get() + 1));
    let mut held = held;
    let pending = carry.pending.len();
    let end = model_lazy::read_region(&mut held, &region, carry)?;
    // The scan's documents from the entry on are the model's.
    let kept = held.lazy.spans.partition_point(|&(_, end)| end <= entry);
    held.lazy.spans.truncate(kept);
    debug_assert!(
        pending == 0,
        "a region's answers are handed out before the next scan"
    );
    let view = model_lazy::LazyHeld::view(&held);
    let last_span = carry
        .last_value
        .take()
        .map(|(first, end)| (first, view.text_offset(end.max(view.front))));
    // Where the scan reads on, the reader there, and the stream's 1-based line there, which the
    // parser's count lags by the line breaks the faults dropped.
    let handed_back = match end {
        model_lazy::RegionEnd::HandBack(at, state) => {
            let resume = view.text_offset(at);
            let line = line0 + count_newlines(&view.text[..resume.min(view.text.len())]);
            Some((at, state, resume, line))
        }
        model_lazy::RegionEnd::End(at) => {
            *exhausted = model_lazy::exhausted_at(at, held.more.last_source);
            None
        }
    };
    if last_span.is_some() {
        held.more.last_span = last_span;
    }
    let Some((at, state, resume, line)) = handed_back else {
        // The model read to the end of the input.
        return Some(false);
    };
    carry.lag = line.saturating_sub(state.parser.line);
    carry.at = Some((at, state));
    held.more.scanned_to = resume;
    Some(true)
}

#[cfg(test)]
thread_local! {
    /// Test-only: how many regions of a lazy source jq's reader model was entered for (#7987 step 7b).
    pub(super) static LAZY_MODEL_REGIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// jq's parser reading the value a lone stream is read on for (#7812): where the value starts in the text,
/// the reader, and how far it has read.
pub(super) struct OpenValueCheck {
    pub(super) start: usize,
    pub(super) reader: jq::JqOpenTail,
    read_to: usize,
}

/// Whether the value a lone stream's scan ends inside holds a fault jq's parser meets in what has been
/// read (#7812). The scan's judgement of an open tail is a bracket and quote count, so a fault inside a
/// container that is still open (`[tru,`, `{x`, `[1 2`, random bytes after a `{`) left it reading on for
/// the close, which a stream may never bring: the run grew until killed, where jq reports the fault as its
/// reader gets to it. jq's parser model ([`jq::JqOpenTail`], #7750) reads the value instead, a piece at a
/// time as the stream is read on, and its first fault ends the read. It reads only a value open past
/// [`OPEN_VALUE_CHECK_WINDOWS`] windows, as the plain route checks one past its look-ahead: a value shorter
/// than that is read on to its close or its end as before, at no cost, and memory stays within that much
/// past it. A regular file keeps its route: its length bounds the read.
pub(super) fn open_value_faults(
    lazy: &LazyJsonInputs,
    more: &mut LazyMore,
    chunk: &LazyChunk,
    check: &mut Option<OpenValueCheck>,
) -> bool {
    let from = chunk.spans.last().map_or(more.scanned_to, |&(_, end)| end);
    // Asked of the source only once the value is long: a stream (standard input is judged by `fstat`).
    open_value_faults_in(lazy.text.as_bytes(), from, check)
        && more
            .rest
            .as_mut()
            .is_some_and(|rest| rest.windows.is_stream())
}

/// [`open_value_faults`] over `text`, whose value open at its end starts at the first byte from `from`
/// that is not white space: `false` while it is open for less than [`OPEN_VALUE_CHECK_WINDOWS`] windows.
pub(super) fn open_value_faults_in(
    text: &[u8],
    from: usize,
    check: &mut Option<OpenValueCheck>,
) -> bool {
    let mut start = from;
    while text
        .get(start)
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        start += 1;
    }
    if text.len().saturating_sub(start) < OPEN_VALUE_CHECK_WINDOWS * lazy_window_bytes() {
        return false;
    }
    let check = match check {
        Some(check) if check.start == start => check,
        _ => check.insert(OpenValueCheck {
            start,
            reader: jq::JqOpenTail::new(),
            read_to: start,
        }),
    };
    let read = check.reader.read(&text[start..], check.read_to - start);
    check.read_to = text.len();
    read == jq::TailRead::Fault
}

/// How many windows a value a stream is read on for may be open past before jq's parser reads it (#7812):
/// the plain route's look-ahead ([`window::LOOKAHEAD_WINDOWS`]).
const OPEN_VALUE_CHECK_WINDOWS: usize = window::LOOKAHEAD_WINDOWS;

/// The rest of a lone stream past the parse error the lazy route reported from what it had read (#7738):
/// jq's reader goes on after a parse error that `input` raises, so a program that asks past it gets what
/// the eager reader reads after it. The stream is read to its end then, and not before: a program that
/// stops at the error (`-n input`, `first(inputs)`) never waits for a stream that does not end. The items
/// already handed out are the first `skip` the eager reader reads over the whole of it.
struct LazyAfterFault {
    pub(super) lazy: LazyJsonInputs,
    pub(super) more: Option<LazyMore>,
    end_of_last: usize,
    pub(super) skip: usize,
    pub(super) items: Option<Box<dyn Iterator<Item = jq::ProducedInput>>>,
    /// The end of the stream, handed out after the last item.
    pub(super) end: Option<jq::ProducedInput>,
}

impl LazyAfterFault {
    pub(super) fn new(
        lazy: &LazyJsonInputs,
        more: LazyMore,
        end_of_last: usize,
        skip: usize,
    ) -> Self {
        let lazy = LazyJsonInputs {
            // A text of its own, not the producer's (which hands out the documents before the fault
            // from it): the windows read after it are read onto it ([`read_lazy_window`]).
            text: std::rc::Rc::new(lazy.text.as_str().to_owned()),
            spans: Vec::new(),
            source: lazy.source,
            seam: lazy.seam.clone(),
            more: None,
            file_start: lazy.file_start,
            ends_stream: lazy.ends_stream,
            stitched: lazy.stitched,
            dropped: lazy.dropped,
            // Its own as well: the producer counts the lines of the documents before the fault in it.
            lossy: lazy.lossy.clone(),
        };
        Self {
            lazy,
            more: Some(more),
            end_of_last,
            skip,
            items: None,
            end: None,
        }
    }

    /// The next item past the ones handed out, and then the end of the stream, once.
    fn next_item(&mut self) -> Option<jq::ProducedInput> {
        if self.items.is_none() {
            let mut more = self.more.take()?;
            read_lazy_rest(&mut self.lazy, &mut more);
            let (items, end) = fault_tail(&self.lazy, &more, self.end_of_last);
            self.items = Some(Box::new(items.skip(self.skip)));
            self.end = Some(jq::ProducedInput::End(end));
        }
        match self.items.as_mut().and_then(Iterator::next) {
            Some(item) => Some(item),
            None => self.end.take(),
        }
    }
}

/// What the eager reader reads of a lazy source from the end of its last document read, at a fault
/// (#5853): its documents and parse errors in order, and how the stream ends (`exhausted`).
fn fault_tail(
    lazy: &LazyJsonInputs,
    more: &LazyMore,
    end_of_last: usize,
) -> (
    Box<dyn Iterator<Item = jq::ProducedInput>>,
    Option<(u32, u64)>,
) {
    let settled = |tail: EofTail| (!tail.unknown).then_some((more.last_source, tail.newlines));
    let tail: Box<dyn Iterator<Item = jq::ProducedInput>>;
    let text = lazy.text.as_str();
    let cx = TailContext {
        stream: false,
        file_start: lazy.dropped.window_start(lazy.file_start),
        src: lazy.source as usize,
        seam: &lazy.seam,
        lossy: lazy.lossy.as_ref(),
        ends_stream: lazy.ends_stream,
        lines_before: lazy.dropped.newlines,
        stop_at_fault: false,
    };
    let (mut values, mut ends, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    match read_json_tail(
        text,
        end_of_last,
        &cx,
        &mut values,
        &mut ends,
        &mut errors,
        &mut None,
    ) {
        Ok(()) => {
            // A stream scanned a chunk at a time has nothing queued behind its lazy
            // documents: it is the only source, or the last of several whose earlier ones
            // have all been read (#6450), and it was clean when it was deferred.
            let mut locations = InputLocations::new(Vec::new());
            locations.extend_from_ends_after(
                lazy.source as usize,
                text,
                lazy.seam.clone(),
                lazy.lossy.as_ref(),
                &ends,
                values.len(),
                lazy.dropped.newlines,
            );
            // #6678: as in `hand_off_later_sources`.
            note_fault_ends(errors.iter().map(|(_, fault)| &fault.error.message));
            tail = Box::new(lazy_tail_items(values, &locations, None, errors));
        }
        // patchcov: coverage tolerate reason="unreachable: the splitter is the more lenient of the two parsers and the prefix parse materializes from its spans, so it cannot find fewer values (the guard `read_json_tail` keeps per segment, #4311)"
        Err(error) => {
            tail = Box::new(std::iter::once(jq::ProducedInput::Error(
                EvalError::new(error.to_string()),
                (lazy.source, UNKNOWN_LINE),
            )));
        } // patchcov: coverage end
    }
    let exhausted = settled(
        more.recorded_tail
            .or_else(|| lossy_stream_end(lazy, more))
            .unwrap_or_else(|| {
                lazy.dropped.count_in(EofTail::of(
                    &[blank_consumed(text.as_bytes(), lazy.dropped, more.scanned_to).as_slice()],
                    false,
                    &more.seams,
                    false,
                ))
            }),
    );
    (tail, exhausted)
}

/// Where the document a file's text ends inside starts, for a chunk that ended at a fault that is only
/// that (`LazyChunk::open_tail`) after its documents up to `from`: the container or string the text
/// does not finish, as [`open_tail_start`] finds it for the stitch, and the documents between `from` and
/// it (a number or literal the scan left before the fault, which the next byte, the cut one's opener,
/// ends). `None` when the text from `from` on is not that.
fn cut_document_start(text: &str, from: usize) -> Option<(usize, Vec<(usize, usize)>)> {
    let bytes = text.as_bytes();
    let past_space = |at: usize| {
        bytes[at.min(bytes.len())..]
            .iter()
            .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            .map_or(bytes.len(), |offset| at + offset)
    };
    let mut start = past_space(from);
    if !matches!(bytes.get(start), Some(b'{' | b'[' | b'"')) {
        start = past_space(token_end(bytes, start));
    }
    if !matches!(bytes.get(start), Some(b'{' | b'[' | b'"')) || !token_runs_to_end(&bytes[start..])
    {
        return None; // patchcov: coverage tolerate-line reason="unreachable: an open tail is the splitter's fault at an opener the text does not close, after at most the one number or literal the scan gives back"
    }
    if past_space(from) == start {
        return Some((start, Vec::new()));
    }
    let gap = lazy_json_scan_chunk(&text[..start], from, usize::MAX);
    (gap.end == ChunkEnd::Done).then_some((start, gap.spans))
}

/// Moves the document `lazy`'s text ends inside, from byte `start`, onto the front of `next`, the file
/// after it (#7480), as [`stitch_json_file_seams`] moves it for the files read whole: `lazy` is then
/// read to `start` and done, and `next` reads on from the moved bytes, its seam saying they are not its
/// lines. The producer's line count of `lazy` (`lines`) learns the bytes moved off its end, which its
/// last reads run on into. `next` has read nothing yet: a file read a window at a time holds no text,
/// one read whole its own.
///
/// The eager reader took the rest of the stream here before, and turned every document left into a
/// value before the first was read: about ten times the text (995 MiB for 100 MB in three files).
fn carry_cut_document(
    lazy: &mut LazyJsonInputs,
    start: usize,
    next: &mut LazyJsonInputs,
    lines: &mut Option<LinePlace>,
    last_source: u32,
) {
    debug_assert!(
        next.spans.is_empty() && next.seam == Seam::NONE && !next.stitched,
        "the next file has read nothing"
    );
    let mut head = std::mem::take(std::rc::Rc::make_mut(&mut lazy.text)).into_bytes();
    let tail = head.split_off(start);
    let mut stitcher = SeamStitcher::default();
    stitcher.move_tail(
        lazy.source as usize,
        &mut lazy.seam,
        start,
        tail,
        &head,
        true,
    );
    *std::rc::Rc::make_mut(&mut lazy.text) = stitched_text(head);
    if let Some(place) = lines.as_mut() {
        place.seam.moved_len = lazy.seam.moved_len;
        place.seam.moved_newline = lazy.seam.moved_newline;
        // The next line break it found may be among the bytes moved off: it is found again.
        place.next_newline = None;
    }
    let carry = stitched_text(stitcher.take_carry(&mut next.seam));
    // The line breaks a window of `lazy` dropped are ahead of its share.
    next.seam = std::mem::take(&mut next.seam)
        .with_lines_before_source(lazy.source as usize, lazy.dropped.newlines);
    std::rc::Rc::make_mut(&mut next.text).insert_str(0, &carry);
    // A file of white space, which the route that reads them whole does not scan, scans the moved bytes.
    let more = next.more.get_or_insert_with(|| LazyMore {
        scanned_to: 0,
        chunks: 0,
        seams: Vec::new(),
        last_source,
        last_span: None,
        recorded_tail: None,
        rest: None,
        model: false,
        sync_before: None,
    });
    more.seams = vec![next.seam.clone()];
}

/// The eager reader of a stream of several files from byte `from` of `lazy` on (#6455), for a
/// fault there or a number or literal it ends in: what [`get_inputs`]' loop reads of these files
/// for a stream it reads eagerly, queued for `input`, and the end of the stream (named on
/// `last_source`). The files before `lazy` were clean and ended between documents, so the stitch
/// over the files from `lazy` on is the one the whole stream's would have been (a stream stitched
/// up front keeps its own), and `lazy`'s position in jq's input was counted through them.
///
/// Files read a window at a time (#7024) are read whole from here: `lazy` has read its rest already
/// ([`read_lazy_rest`]), and a later file has read nothing yet. `lazy`'s text then starts at a line
/// start past the text its windows dropped, maybe inside the last document read, so what comes before
/// `from` is blanked for the stitch and the end of the stream, which read the text from its front.
pub(super) fn hand_off_later_sources(
    lazy: &LazyJsonInputs,
    from: usize,
    later: &mut [LazyJsonInputs],
    last_source: u32,
) -> (
    Box<dyn Iterator<Item = jq::ProducedInput>>,
    Option<(u32, u64)>,
) {
    #[cfg(test)]
    HAND_OFFS.with(|n| n.set(n.get() + 1));
    let ends_stream = later
        .last()
        .map_or(lazy.ends_stream, |source| source.ends_stream);
    let tags: Vec<u32> = std::iter::once(lazy.source)
        .chain(later.iter().map(|source| source.source))
        .collect();
    // `lazy` goes on handing out the documents before `from` from its own text.
    let mut raws: Vec<Vec<u8>> =
        std::iter::once(blank_consumed(lazy.text.as_bytes(), lazy.dropped, from))
            .chain(later.iter_mut().map(|source| {
                let text = std::mem::take(std::rc::Rc::make_mut(&mut source.text)).into_bytes();
                match source.more.as_mut().and_then(|more| more.rest.as_mut()) {
                    // A later file read in windows has read none of its text yet (the producer has not
                    // reached it): the rest is all of it, and its buffer is taken over, not copied.
                    Some(rest) => {
                        debug_assert!(text.is_empty(), "a later file is not read yet");
                        rest.windows.take_rest(report_input_read_failure)
                    }
                    None => text,
                }
            }))
            .collect();
    let seams = if lazy.stitched {
        std::iter::once(lazy.seam.clone())
            .chain(later.iter().map(|source| source.seam.clone()))
            .collect()
    } else {
        // A seam names the file its moved bytes came from by its position among the files stitched,
        // which is its tag: the files before `lazy` stand in empty, as they carry nothing on.
        let before = lazy.source as usize;
        let mut all: Vec<Vec<u8>> = std::iter::repeat_with(Vec::new)
            .take(before)
            .chain(std::mem::take(&mut raws))
            .collect();
        // #7480: `lazy` may start with a document an earlier file ended inside, carried onto it by the
        // producer; the stitch goes on from that, and records what it moves off `lazy`'s end itself.
        let carried = Seam {
            moved_len: 0,
            moved_newline: None,
            ..lazy.seam.clone()
        };
        let mut seeds = vec![Seam::NONE; before];
        seeds.push(carried);
        let mut seams = stitch_json_file_seams_onto(all.iter_mut(), true, false, seeds);
        raws = all.split_off(before);
        // The line breaks ahead of what the stitch moved off `lazy` are counted from its text's front,
        // past what its windows dropped.
        seams
            .split_off(before)
            .into_iter()
            .map(|seam| seam.with_lines_before_source(before, lazy.dropped.newlines))
            .collect::<Vec<_>>()
    };
    let texts: Vec<String> = raws.into_iter().map(stitched_text).collect();
    let last = texts.len() - 1;
    let mut next_file = lazy.dropped.window_start(lazy.file_start);
    let (mut values, mut errors) = (Vec::new(), Vec::new());
    let mut locations = InputLocations::new(Vec::new());
    for (pos, (text, seam)) in texts.iter().zip(&seams).enumerate() {
        let src = tags[pos] as usize;
        let file_start = next_file;
        if pos < last {
            next_file = advance_position(next_file, text.as_bytes());
        }
        // The line breaks `lazy`'s windows dropped come before its text; a later file's text is whole.
        let lines_before = if pos == 0 { lazy.dropped.newlines } else { 0 };
        let cx = TailContext {
            stream: false,
            file_start,
            src,
            seam,
            // Every file is UTF-8 on this route, so none is a substitution.
            lossy: None,
            ends_stream: pos == last && ends_stream,
            lines_before,
            stop_at_fault: false,
        };
        let before = values.len();
        let mut ends = Vec::new();
        let offset = if pos == 0 { from } else { 0 };
        match read_json_tail(
            text,
            offset,
            &cx,
            &mut values,
            &mut ends,
            &mut errors,
            &mut None,
        ) {
            Ok(()) => {}
            // patchcov: coverage tolerate reason="unreachable: the splitter is the more lenient of the two parsers and the prefix parse materializes from its spans, so it cannot find fewer values (the guard `read_json_tail` keeps per segment, #4311)"
            Err(error) => {
                let failed = jq::ProducedInput::Error(
                    EvalError::new(error.to_string()),
                    (tags[pos], UNKNOWN_LINE),
                );
                return (Box::new(std::iter::once(failed)), None);
            } // patchcov: coverage end
        }
        locations.extend_from_ends_after(
            src,
            text,
            seam.clone(),
            None,
            &ends,
            values.len() - before,
            lines_before,
        );
    }
    let sources: Vec<&[u8]> = texts.iter().map(String::as_bytes).collect();
    let end = EofTail::of(&sources, false, &seams, false);
    // #6678: the faults the eager reader found are the stream's all, and the hook places the
    // failures behind each by whether it is at the end of the text, as for a stream read eagerly.
    note_fault_ends(errors.iter().map(|(_, fault)| &fault.error.message));
    (
        Box::new(lazy_tail_items(values, &locations, None, errors)),
        (!end.unknown).then_some((last_source, end.newlines)),
    )
}

/// Where the producer is in the source it is reading: every field is an offset into that source's
/// text, so the next source starts from a fresh one.
struct LazyCursor {
    /// The next document of the source.
    pub(super) next: usize,
    /// The line counter's place in the text, kept between reads without a borrow of it; `None`
    /// before the first read.
    pub(super) lines: Option<LinePlace>,
    /// The index over the documents being read (#5854).
    pub(super) batch: Option<LazyBatch>,
    /// How much text the next batch covers.
    batch_bytes: usize,
    /// The member counts of the documents before, which size the next one's map (#7260).
    siblings: jq::SiblingShape,
}

impl Default for LazyCursor {
    fn default() -> Self {
        Self {
            next: 0,
            lines: None,
            batch: None,
            batch_bytes: LAZY_BATCH_FIRST_BYTES,
            siblings: jq::SiblingShape::default(),
        }
    }
}
