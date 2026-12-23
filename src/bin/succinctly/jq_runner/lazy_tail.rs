//! What the lazy route leaves for `input` and `inputs`, and its `-R` producer.

use super::*;

/// The producer the `input` queue pulls `-R`'s lines from (#5857): jq reads the files as one stream
/// of lines, so a line that a file ends without a newline goes on into the next, and each read
/// converts the next line to a string and counts its line number.
///
/// A line is placed where [`remap_ends_to_locations`] places it: in the file holding its newline,
/// at that file's count of newlines before it, and a final line without one in the last file, at
/// that file's own length. `files` are each source's tag and text; the end of the stream is
/// `exhausted`.
#[cfg(test)]
pub(super) fn lazy_raw_producer(
    files: Vec<(u32, String)>,
    exhausted: Option<(u32, u64)>,
) -> jq::InputProducer {
    lazy_raw_producer_windowed(files, None, exhausted)
}

/// [`lazy_raw_producer`] for files read a window at a time (#7023, #7024): `files` holds the text read
/// of each so far (the first window of the first, nothing of the rest), and `rest` reads the windows
/// after it, for each file in turn, each when the lines of the one before are over. A window ends at a
/// line break, so a line is never split by one, and the text of a window is dropped before the next is
/// read, so two are never held together (#7323). A file's last line without a line break is the front of the next file's first, as jq reads it.
pub(super) fn lazy_raw_producer_windowed(
    files: Vec<(u32, String)>,
    rest: Option<Vec<Option<window::LineWindows>>>,
    exhausted: Option<(u32, u64)>,
) -> jq::InputProducer {
    let mut files = files;
    // A file read in windows is not counted before the program starts: the end of the stream is the
    // newlines the producer has counted when it gets there, and `<unknown>` if the last line has none.
    let windowed = rest.is_some();
    let mut rest = rest.unwrap_or_default();
    let last = files.len().saturating_sub(1);
    // The file being read and the offset in it, the newlines of that file read so far (a line's
    // number is the count at its own newline, and a final line without one is on the file's
    // last), and the front of a line an earlier file left open.
    let (mut file, mut at) = (0usize, 0usize);
    // #7472: 64 bits, as jq's `size_t` count: past 2^32 lines it does not wrap.
    let mut newlines = line_seed() as u64;
    let mut open = String::new();
    let mut ended_open = false;
    Box::new(move || {
        while file < files.len() {
            let (tag, text) = &files[file];
            if let Some(newline) = text.as_bytes()[at..].iter().position(|&b| b == b'\n') {
                let end = at + newline;
                let mut line = std::mem::take(&mut open);
                line.push_str(&text[at..end]);
                at = end + 1;
                newlines = newlines.saturating_add(1);
                return jq::ProducedInput::Document(
                    OwnedValue::String(line.into()),
                    *tag,
                    newlines,
                );
            }
            open.push_str(&text[at..]);
            // The text is all handed out (its tail is in `open`), so it goes before the next window
            // is read: the two are never held together (#7323). On a pipe the first window is the
            // 4 MiB probe, which the next window's read was otherwise allocated beside.
            files[file].1 = String::new();
            at = 0;
            // The next window of a file read in windows.
            if let Some(next) = rest
                .get_mut(file)
                .and_then(Option::as_mut)
                .and_then(|windows| {
                    #[cfg(test)]
                    LAZY_RAW_HELD_AT_READ.with(|n| {
                        let held: usize = files.iter().map(|(_, text)| text.capacity()).sum();
                        n.set(n.get().max(held));
                    });
                    windows.next_window(None, report_input_read_failure)
                })
            {
                files[file].1 = raw_window_text(next);
                continue;
            }
            if file == last {
                break;
            }
            // Past the file: its windows (the open file they read) are no longer needed.
            if let Some(done) = rest.get_mut(file) {
                *done = None;
            }
            file += 1;
            newlines = line_seed() as u64;
        }
        if open.is_empty() {
            return jq::ProducedInput::End(if windowed {
                files
                    .get(last)
                    .map(|(tag, _)| *tag)
                    .zip(Some(newlines))
                    .filter(|_| !ended_open)
            } else {
                exhausted
            });
        }
        // A final line without a newline: the last file's, on that file's last line.
        let line = std::mem::take(&mut open);
        file = files.len();
        ended_open = true;
        jq::ProducedInput::Document(OwnedValue::String(line.into()), files[last].0, newlines)
    })
}

/// `-R`'s lines with jq's substitution of any byte that is not UTF-8 (#1742): per line, since jq's
/// end-of-buffer fixup (#1717) is relative to each line's end. Splitting on `\n` first is safe amid
/// invalid UTF-8, as 0x0A is never part of a multi-byte sequence, and joining restores the layout.
pub(super) fn substitute_raw_lines(bytes: Vec<u8>) -> String {
    // #5476: a line is decoded whole, never a 4,095-byte read at a time, so a character that
    // straddles the end of a read is kept, as jq 1.8.2 keeps it. There is no code for jq 1.7.1's
    // reading, so the profile may not ask for it.
    const _: () = assert!(JQ_READER.raw_keeps_straddling_character);
    bytes
        .split(|&b| b == b'\n')
        .map(succinctly::text::utf8::substitute_invalid_utf8_jq_style)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text of a window of `-R`'s lines (a window is whole lines, so the lines are the file's).
pub(super) fn raw_window_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| substitute_raw_lines(e.into_bytes()))
}

/// Leaves a stream's lazy documents for the call site that seeds the `input` queue, which takes them.
/// A stream of several files defers one source per file, in order (#5857).
pub(super) fn defer_lazy_start(
    text: std::rc::Rc<String>,
    spans: Vec<(usize, usize)>,
    src: usize,
    seam: Seam,
    more: Option<LazyMore>,
) {
    LAZY_JSON_INPUTS.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(std::collections::VecDeque::new)
            .push_back(LazyJsonInputs {
                text,
                spans,
                source: src as u32,
                seam,
                more,
                file_start: StreamOrigin::ALONE.file,
                ends_stream: false,
                stitched: false,
                dropped: DroppedText::default(),
                lossy: None,
            });
    });
}

/// Gives the source [`defer_lazy_start`] deferred last the bytes its text, already substituted with its
/// seams, was made of (#7934): its documents' lines count jq's reads in them.
pub(super) fn mark_lazy_read_as(lossy: LossySource) {
    LAZY_JSON_INPUTS.with(|slot| {
        if let Some(last) = slot.borrow_mut().as_mut().and_then(|q| q.back_mut()) {
            last.lossy = Some(lossy);
        }
    });
}

/// Records whether the stream ends in the last byte of the source [`defer_lazy_start`] deferred
/// last (#6455): no file after it failed to open.
pub(super) fn mark_lazy_stream_end(ends_stream: bool) {
    LAZY_JSON_INPUTS.with(|slot| {
        if let Some(last) = slot.borrow_mut().as_mut().and_then(|q| q.back_mut()) {
            last.ends_stream = ends_stream;
        }
    });
}

/// Gives the source [`defer_lazy_start`] deferred last the bytes its text is jq's substitution of: a
/// stream whose front is not UTF-8 (#7738), read on a window at a time from there.
pub(super) fn mark_lazy_lossy(lossy: LossySource) {
    LAZY_JSON_INPUTS.with(|slot| {
        if let Some(last) = slot.borrow_mut().as_mut().and_then(|q| q.back_mut()) {
            let len = lossy.original.len();
            last.seam = std::mem::take(&mut last.seam).after_substitution(len, &lossy.edits);
            if let Some(more) = last.more.as_mut() {
                more.seams = std::mem::take(&mut more.seams)
                    .into_iter()
                    .map(|seam| seam.after_substitution(len, &lossy.edits))
                    .collect();
                last.lossy = Some(lossy);
            }
        }
    });
}

/// Records that the stream [`defer_lazy_start`] deferred was stitched up front (#6455).
pub(super) fn mark_lazy_stitched() {
    LAZY_JSON_INPUTS.with(|slot| {
        if let Some(last) = slot.borrow_mut().as_mut().and_then(|q| q.back_mut()) {
            last.stitched = true;
        }
    });
}

/// [`stitch_json_file_seams`] over files already decoded (#6455), which every one was as UTF-8.
pub(super) fn stitch_json_texts(
    raw_inputs: &mut [(Option<usize>, String)],
    seams: &mut Vec<Seam>,
    resumes: bool,
    stream: bool,
) {
    let mut bytes: Vec<Vec<u8>> = raw_inputs
        .iter_mut()
        .map(|(_, raw)| std::mem::take(raw).into_bytes())
        .collect();
    // #7921: the seams the files came with hold nothing but the BOM's lead, which the stitch keeps.
    let leads: Vec<usize> = seams.iter().map(|seam| seam.lead).collect();
    *seams = stitch_json_file_seams(bytes.iter_mut(), resumes, stream, &leads);
    for ((_, raw), bytes) in raw_inputs.iter_mut().zip(bytes) {
        *raw = stitched_text(bytes);
    }
}

/// A file's text after [`stitch_json_file_seams`] moved bytes off or onto it. Every file was UTF-8
/// and a stitch cuts where a token starts, which is an ASCII byte, so each still is.
pub(super) fn stitched_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| {
        // patchcov: coverage tolerate-line reason="unreachable: a stitch cuts at a token's first byte, which is ASCII"
        String::from_utf8_lossy(e.as_bytes()).into_owned()
    })
}

/// Seeds the `input` queue with what [`get_inputs`] read (#723): the lazy stream it deferred, whose
/// documents are converted as the program reads them (#5661), or the documents it read eagerly,
/// with the parse errors that came with them. Taking [`LAZY_JSON_INPUTS`] is what tells the two
/// apart, so a test can seed the queue the way [`run`] does (#5958).
pub(super) fn seed_input_queue(
    slurp: bool,
    inputs: Vec<OwnedValue>,
    locations: &InputLocations,
    trailing_error: Option<TrailingParseError>,
    resumed_errors: Vec<(usize, TrailingParseError)>,
) {
    if let Some(walked) = LAZY_SEQ_WALKS.with(|slot| slot.borrow_mut().take()) {
        // #7775: a `--seq` stream walked as the program reads it.
        debug_assert!(inputs.is_empty() && trailing_error.is_none() && resumed_errors.is_empty());
        jq::seed_remaining_inputs_from(walked.into_producer());
        locations.count_reads_past_end(slurp);
    } else if let Some(lazy) = LAZY_SEQ_INPUTS.with(|slot| slot.borrow_mut().take()) {
        // #6500: a `--seq` stream's records, converted as the program reads them, with the
        // reader's faults between them. `inputs` is empty and the faults are in `lazy`.
        debug_assert!(inputs.is_empty() && trailing_error.is_none() && resumed_errors.is_empty());
        debug_assert!(
            locations.unopened_end().is_none(),
            "a missing last file takes the eager route"
        );
        jq::seed_remaining_inputs_from(lazy.into_producer(locations.exhausted(slurp)));
        locations.count_reads_past_end(slurp);
    } else if let Some(files) = LAZY_RAW_INPUTS.with(|slot| slot.borrow_mut().take()) {
        // #5857: `-R`'s lines, converted as the program reads them. There is no parse error to
        // queue behind them, and `inputs` is empty.
        debug_assert!(inputs.is_empty() && trailing_error.is_none() && resumed_errors.is_empty());
        let windows = LAZY_RAW_WINDOWS.with(|slot| slot.borrow_mut().take());
        jq::seed_remaining_inputs_from(end_producer_at(
            locations.unopened_end(),
            last_item_at(
                locations.last_value_end(),
                None,
                lazy_raw_producer_windowed(files, windows, locations.exhausted(slurp)),
            ),
        ));
        locations.count_reads_past_end(slurp);
    } else if let Some(lazy) = LAZY_JSON_INPUTS.with(|slot| slot.borrow_mut().take()) {
        // #5661: a stream whose documents are converted as the program reads them. A clean
        // one has `inputs` empty, and so is `locations`' line table: each document's line
        // is counted when it is read, one forward pass over the text in all. One that
        // turned malformed (#5853) has the documents and parse errors after its lazy start
        // in `inputs` and `resumed_errors`, and they follow it in order.
        note_fault_ends(
            resumed_errors
                .iter()
                .map(|(_, fault)| &fault.error.message)
                .chain(trailing_error.iter().map(|fault| &fault.error.message)),
        );
        let tail = lazy_tail_items(inputs, locations, trailing_error, resumed_errors);
        jq::seed_remaining_inputs_from(end_producer_at(
            locations.unopened_end(),
            last_item_at(
                locations.last_value_end(),
                locations.fault_end(),
                lazy_json_producer_then(lazy, Box::new(tail), locations.exhausted(slurp)),
            ),
        ));
        locations.count_reads_past_end(slurp);
    } else {
        // Moves rather than clones: `inputs` isn't read again on
        // this branch (the null-input arm below uses `OwnedValue::
        // Null` directly; the non-null arm pops from the queue this
        // seeds, not from `inputs`) -- review catch: an earlier
        // version cloned every document here for no reason, doubling
        // peak memory for the whole input set.
        //
        // `locations` itself is *not* consumed: it stays alive as the
        // file table `ErrorAt::Live` resolves the queue's opaque
        // source tags against (#1309).
        debug_assert_eq!(
            inputs.len(),
            locations.per_value().len(),
            "one location per queued document"
        );
        // #7472: each document carries its line's low word, and `highs` the high words, as the
        // table keeps them: no wider entry per document.
        let mut highs = locations.per_value().highs().clone();
        let mut queue: Vec<(OwnedValue, u32, u32)> = inputs
            .into_iter()
            .zip(locations.per_value().entries().iter().copied())
            .map(|(v, (src, low))| (v, src, low))
            .collect();
        // #6480: the last value, read at a last file that did not open, unless a fault follows it.
        let documents = queue.len();
        if let (Some(end), Some(last)) = (locations.last_value_end(), queue.last_mut()) {
            if trailing_error.is_none()
                && resumed_errors.iter().all(|&(before, _)| before < documents)
            {
                (last.1, last.2) = (end.0, highs.resplit_last(documents - 1, end.1));
            }
        }
        // A stream that turned malformed partway queues each parse
        // error behind the documents before it (#2961), and the
        // documents jq read after resuming behind it (#4311).
        let errors = resumed_errors
            .into_iter()
            .chain(trailing_error.map(|t| (documents, t)))
            // As a plain error: jq's `try input catch .` catches a
            // parse error like any other, where the materializer's
            // own error is tagged as an uncatchable decode failure.
            .map(|(before, t)| (before, EvalError::new(t.error.message), (t.source, t.line)))
            .collect::<Vec<_>>();
        // #6480: a fault at the end of the text, raised at a last file that did not open. It is
        // the text's first fault, and so the only one.
        let mut errors = errors;
        if let (Some(end), Some(last)) = (locations.fault_end(), errors.last_mut()) {
            last.2 = end;
        }
        // #6625, #6656: a text's faults each say whether they are at the end of the text.
        note_fault_ends(errors.iter().map(|(_, error, _)| error.to_string()));
        jq::seed_remaining_inputs_with_line_highs(queue, highs, locations.exhausted(slurp), errors);
        // #4303: where the stream's own end was recorded, reads past it
        // move on from it as jq's do. A slurp read the whole stream to build its one value, so
        // every read past that value is already past the end: line 0 and `<unknown>` (#6145).
        locations.count_reads_past_end(slurp);
    }
    // #7863: after a mark that breaks off, jq's parser never leaves its fault, so every later read
    // of `input` fails again, worded as jq words it (the first read keeps the documented wording).
    if BROKEN_MARK_STREAM.with(std::cell::Cell::get) {
        jq::repeat_input_fault_at_end("Malformed BOM");
    }
    install_open_failure_hook();
}

/// Records, for each fault of a text (#6625, #6656), whether it is at the end of the text, for the
/// hook to place the failures after it by, when the text has more than the one fault the whole
/// read names ([`FAULT_ENDS_TEXT`]). The text of a fault tells them apart, as
/// `seq_faults_all_before_end` does.
pub(super) fn note_fault_ends<M: AsRef<str>>(messages: impl Iterator<Item = M>) {
    // Cheapest test first: most runs have no failure pending, and `--seq`'s own per-fault flags
    // (#6643) are not replaced.
    if PENDING_OPEN_FAILURES.with(|pending| pending.borrow().is_empty())
        || SEQ_FAULT_ENDS.with(|slot| !slot.borrow().is_empty())
    {
        return;
    }
    let ends: std::collections::VecDeque<bool> = messages
        .map(|message| fault_is_at_eof(message.as_ref()))
        .collect();
    if ends.len() > 1 {
        SEQ_FAULT_ENDS.with(|slot| *slot.borrow_mut() = ends);
    }
}

/// Whether a parse error's message says the fault is at the end of the text: jq's `... at EOF`.
pub(super) fn fault_is_at_eof(message: &str) -> bool {
    message.contains(" at EOF")
}

/// Where jq's reader stands when a last file did not open and a fault at the end of the text is met
/// (#6788): that file's source, line 0. `None` when the last file opened, or none was named.
pub(super) fn unopened_tail_location(files: &[PathBuf]) -> Option<(usize, usize)> {
    UNOPENED_TAIL_NAME
        .with(|tail| tail.borrow().is_some())
        .then_some((files.len(), 0))
}

/// What a stream that turned malformed after its lazy start (#5853) hands out once the lazy
/// documents are read: the documents the eager loop read after them, each parse error ahead of the
/// document its "documents before it" count names, then the trailing error. The same order
/// `seed_remaining_inputs_with_errors` gives a queue.
pub(super) fn lazy_tail_items(
    inputs: Vec<OwnedValue>,
    locations: &InputLocations,
    trailing_error: Option<TrailingParseError>,
    resumed_errors: Vec<(usize, TrailingParseError)>,
) -> LazyTail {
    debug_assert_eq!(
        inputs.len(),
        locations.per_value().len(),
        "one location per queued document"
    );
    let documents = inputs.len();
    LazyTail {
        values: inputs.into_iter(),
        places: locations.per_value().clone(),
        index: 0,
        errors: resumed_errors
            .into_iter()
            .chain(trailing_error.map(|t| (documents, t)))
            .collect::<Vec<_>>()
            .into_iter()
            .peekable(),
    }
}

/// The items [`lazy_tail_items`] hands out, one at a time: building them all up front would hold a
/// second copy of every value's slot beside the vector they come from (#5856).
pub(super) struct LazyTail {
    pub(super) values: std::vec::IntoIter<OwnedValue>,
    /// `(source, line)` of every value, in order.
    pub(super) places: jq::LineTable,
    /// How many values were handed out.
    pub(super) index: usize,
    pub(super) errors: std::iter::Peekable<std::vec::IntoIter<(usize, TrailingParseError)>>,
}

impl Iterator for LazyTail {
    type Item = jq::ProducedInput;

    fn next(&mut self) -> Option<jq::ProducedInput> {
        // Each error comes ahead of the document its count names, and the ones left after the last
        // document come last.
        let error_next = self
            .errors
            .peek()
            .is_some_and(|&(before, _)| before <= self.index || self.values.len() == 0);
        if error_next {
            // As a plain error: jq's `try input catch .` catches a parse error like any other,
            // where the materializer's own error is tagged as an uncatchable decode failure.
            return self.errors.next().map(|(_, t)| {
                jq::ProducedInput::Error(EvalError::new(t.error.message), (t.source, t.line))
            });
        }
        let value = self.values.next()?;
        let (source, line) = self.places.get(self.index)?;
        self.index += 1;
        Some(jq::ProducedInput::Document(value, source, line))
    }
}
