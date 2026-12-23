//! Reading every input before the program runs: the eager route.

use super::*;

/// A parse error that ended a JSON input stream after a clean prefix of
/// documents (#2961): the error, and the `(source, line)` jq's marker names
/// once its parser has stopped there.
pub(super) struct TrailingParseError {
    pub(super) error: EvalError,
    pub(super) source: u32,
    pub(super) line: u64,
    /// A `--seq -s` warning jq raises only on the `next_input` call after
    /// the slurped array (#3201): the driver prints it as an ignored parse
    /// error, not an uncaught one, and it never costs exit 5. `input`/
    /// `inputs` still receive it as an error.
    pub(super) seq_warning: bool,
    /// Reported as jq's main loop words a parse error, `jq: parse error: ...`, not as an error at an
    /// input (#6061).
    pub(super) as_parse_error: bool,
}

/// What [`get_inputs`] read: every document, their locations, and -- when a
/// JSON input stream turned malformed partway -- the parse error that ended
/// it, to be raised only after the documents before it.
///
/// The fourth element is the parse errors documents follow, each with how many
/// documents come before it: a program using `input`/`inputs` sees jq resume
/// after a parse error at its next read (#4311). Empty on every other route,
/// which stops at the first parse error as jq's main loop does.
pub(super) type Inputs = (
    Vec<OwnedValue>,
    InputLocations,
    Option<TrailingParseError>,
    Vec<(usize, TrailingParseError)>,
);

/// Get input values based on arguments.
/// Returns Err(i32) for validation failures (exit code), Ok(Err) for other errors.
///
/// #6480: when the last file named did not open, jq's reader ends at that file: the locations get
/// one more source past the files that opened, which names it.
pub(super) fn get_inputs(
    args: &JqCommand,
    force_read_under_null_input: bool,
    track_eof: bool,
    open_failed: &mut bool,
    opened: &mut Vec<PathBuf>,
) -> std::result::Result<Result<Inputs>, i32> {
    let mut inputs = read_inputs(
        args,
        force_read_under_null_input,
        track_eof,
        open_failed,
        opened,
    );
    if let Ok(Ok((_, locations, ..))) = &mut inputs {
        take_unopened_tail(locations);
    }
    inputs
}

/// `producer`, with the end it finds replaced by the unopened last file's (#6480): a lazy route
/// settles its end from the last file that opened.
pub(super) fn end_producer_at(
    end: Option<(u32, u64)>,
    mut producer: jq::InputProducer,
) -> jq::InputProducer {
    match end {
        None => producer,
        Some(end) => Box::new(move || match producer() {
            jq::ProducedInput::End(_) => jq::ProducedInput::End(Some(end)),
            produced => produced,
        }),
    }
}

/// `producer`, with its last item placed at a last file that did not open (#6480): the last
/// document at `document_end`, a value that completes only at the end of the input, and the last
/// parse error at `fault_end`, a fault at the end of the text. It reads one item ahead to know an
/// item is the last.
pub(super) fn last_item_at(
    document_end: Option<(u32, u64)>,
    fault_end: Option<(u32, u64)>,
    mut producer: jq::InputProducer,
) -> jq::InputProducer {
    if document_end.is_none() && fault_end.is_none() {
        return producer;
    }
    let mut ahead: Option<jq::ProducedInput> = None;
    Box::new(move || {
        let item = ahead.take().unwrap_or_else(&mut producer);
        // Whether the item just read is the last: the next is the end. Asked only of an item that
        // would be placed.
        let mut is_last = |ahead: &mut Option<jq::ProducedInput>| {
            let next = producer();
            let last = matches!(next, jq::ProducedInput::End(_));
            *ahead = Some(next);
            last
        };
        match item {
            jq::ProducedInput::Document(value, source, line) => {
                let (source, line) = document_end
                    .filter(|_| is_last(&mut ahead))
                    .unwrap_or((source, line));
                jq::ProducedInput::Document(value, source, line)
            }
            // A text whose first fault is at its end holds no other, so a placed fault is the last.
            jq::ProducedInput::Error(error, at) => {
                let at = fault_end.filter(|_| is_last(&mut ahead)).unwrap_or(at);
                jq::ProducedInput::Error(error, at)
            }
            end => end,
        }
    })
}

/// The name of the last file named, when it did not open, among `failures` after `opened` files
/// that did (#6480). A directory last opened, and has its own source already.
pub(super) fn unopened_tail_name(
    failures: &[(usize, InputFileOpenError)],
    opened: usize,
) -> Option<String> {
    failures
        .last()
        .filter(|(at, failure)| *at >= opened && !failure.is_directory())
        .map(|(_, failure)| input_display_name(&failure.path))
}

/// Gives `locations` the source of the last file named, when it did not open (#6480), unless an
/// earlier call took it: a slurp settles its value's location from it before it returns.
pub(super) fn take_unopened_tail(locations: &mut InputLocations) {
    if let Some(name) = UNOPENED_TAIL_NAME.with(|tail| tail.borrow_mut().take()) {
        locations.end_at_unopened_tail(name);
        locations.last_value_at_tail = LAST_VALUE_AT_TAIL.with(|at| at.replace(false));
        locations.fault_at_tail = FAULT_AT_TAIL.with(|at| at.replace(false));
    }
}

/// The first fault of the JSON text the files `raws` make, as [`first_stream_fault`] says it, for
/// the modes that read a JSON text with its own parser: `-R`, `--seq`, `--stream`,
/// `--stream-errors`, DSV and `--validate` raise their own faults, or none. One definition for
/// [`fault_reaches_end`] and [`json_text_faults`].
fn json_text_first_fault(raws: &[Vec<u8>], args: &JqCommand) -> Option<(usize, bool)> {
    if args.raw_input
        || args.seq
        || args.stream
        || args.stream_errors
        || args.input_dsv.is_some()
        || args.validate
    {
        return None;
    }
    first_stream_fault(raws)
}

/// Whether the JSON text the files `raws` make faults somewhere (#6663). The reads of a program that
/// reads `input` meet each fault and go on past it, reaching the failures after it as they do, so
/// the hook places them, whatever the text's last token is. The up-front route cuts its report at
/// the first fault, which is right only for the main loop's own read of it, and that route is the
/// one a last value that completes only at its end (`2` of `1 }` and `2`) sends the run to.
fn json_text_faults(raws: &[Vec<u8>], args: &JqCommand) -> bool {
    json_text_first_fault(raws, args).is_some()
}

/// Whether the first fault of the JSON text the files `raws` make is at its end (#6480): `[1,`
/// waits for more, so jq's parser asks the reader past the last file before it gives up, and the
/// fault is raised there. `--seq` and the streaming readers raise their own faults.
fn fault_reaches_end(raws: &[Vec<u8>], args: &JqCommand) -> bool {
    matches!(json_text_first_fault(raws, args), Some((_, true)))
}

/// Whether the last value of the text the files `raws` make completes only at its end (#6480): a
/// bare number or literal in the last bytes (`12`, the `2` of `1\n2`), or under `-R` a last line
/// with no newline. jq's parser asks the reader for more before it knows the value is complete,
/// which sends the reader past the last file, so the value carries the position there. A string or
/// container ends on its own closing byte, and a text that faults first is a fault's to place.
/// `--seq` and the streaming readers place their values themselves, and `--validate` checks each
/// file on its own.
pub(super) fn last_value_reaches_end(raws: &[Vec<u8>], args: &JqCommand) -> bool {
    last_value_reaches_end_past_faults(raws, args, false)
}

/// [`last_value_reaches_end`], where `past_faults` says the reads of the program go on past a fault
/// in the text (#6712), so a last value after one is placed at the end like any other.
fn last_value_reaches_end_past_faults(
    raws: &[Vec<u8>],
    args: &JqCommand,
    past_faults: bool,
) -> bool {
    if args.seq || args.stream || args.stream_errors || args.validate {
        return false;
    }
    if let Some(delimiter) = args.input_dsv {
        // #6669: a quote still open at the end of the last file with bytes leaves its one record
        // asking for more, and no file after it opened to join it (#6601), so the row is read at
        // the file that did not open, as `-R`'s last line with no newline is.
        return raws
            .iter()
            .rev()
            .find(|raw| !raw.is_empty())
            .is_some_and(|raw| {
                open_dsv_record_start(raw, dsv_config(delimiter).quote_char).is_some()
            });
    }
    let Some(last) = raws.iter().rev().find(|raw| !raw.is_empty()) else {
        return false;
    };
    !source_ends_cleanly(last, args)
        && (args.raw_input || past_faults || first_stream_fault(raws).is_none())
}

/// [`get_inputs`], up to the source for a last file that did not open.
pub(super) fn read_inputs(
    args: &JqCommand,
    force_read_under_null_input: bool,
    track_eof: bool,
    open_failed: &mut bool,
    opened: &mut Vec<PathBuf>,
) -> std::result::Result<Result<Inputs>, i32> {
    // What an earlier read on this thread deferred for the queue and did not hand over is not
    // this read's (#5857): the call site that seeds the queue takes the first slot it finds.
    LAZY_JSON_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_RAW_WINDOWS.with(|slot| *slot.borrow_mut() = None);
    LAZY_STREAM_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_SEQ_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_SEQ_WALKS.with(|slot| *slot.borrow_mut() = None);
    defer_open_failures(Vec::new(), false);
    RAW_OPEN_FAILURES_POSSIBLE.with(|possible| possible.set(false));
    LAZY_OPEN_FAILED.with(|seen| seen.set(false));
    SLURP_DIRECTORY_READ.with(|slurp| slurp.set(false));
    LAST_DIRECTORY_READ.with(|read| read.set(false));
    SLURP_READ_SEEN.with(|seen| seen.set(false));
    BROKEN_MARK_STREAM.with(|broken| broken.set(false));
    UNOPENED_TAIL_NAME.with(|tail| *tail.borrow_mut() = None);
    LAST_VALUE_AT_TAIL.with(|at| at.set(false));
    FAULT_AT_TAIL.with(|at| at.set(false));
    // Null input mode: use null as the single input -- unless the filter
    // itself uses `input`/`inputs`/`input_line_number` (#723), in which case
    // the caller passes `force_read_under_null_input: true` to fall through
    // to the real read below instead: `-n` makes the top-level `.` null, but
    // `input`/`inputs` must still see the real stdin/files (`jq -n 'reduce
    // inputs as $x (0;.+$x)'` is jq's own idiomatic streaming-aggregation
    // pattern, oracle-confirmed). The caller is responsible for still
    // presenting `.` as `null` to the filter itself in that case -- this
    // function only controls what gets *read*, not what the top-level
    // invocation's input value is.
    if args.null_input && !force_read_under_null_input {
        // jq prints `(at <unknown>)` under -n: there is no input to point at.
        return Ok(Ok((
            vec![OwnedValue::Null],
            InputLocations::unknown(),
            None,
            Vec::new(),
        )));
    }

    // Get input files
    let files = get_input_files(args);
    // Shared by the open-failure deferral, `seq_warnings_apply` below, the `-n`-forced-read
    // fallback just after it, and the `build_seq_values` gate further down -- one definition rather
    // than hand-copies of the same shape, so a future change to it can't desynchronize them
    // (CLAUDE.md: "Duplicated predicates diverge silently").
    let seq_stream_shape = args.seq && !args.raw_input && args.input_dsv.is_none();
    // #6584: whether the `--seq` readers place each read where jq's reader stands when it completes
    // it, a fault included: their positions follow the reader into the next file, and a last file
    // that did not open is a source of their own (below, #6588). A slurp reads every file first.
    let mut seq_readers_place_reads = false;

    // #5498: a program that asks for the `--stream` events as it goes reads them from the files a
    // chunk at a time, as jq does, and not from their bytes read whole first.
    if stream_read_in_chunks(args, track_eof) {
        let (files, readers, unopened_tail, tail_is_source) = match open_chunked_inputs(&files) {
            Ok(opened_inputs) => opened_inputs,
            Err(e) => return Ok(Err(e)),
        };
        opened.clone_from(&files);
        let locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        // #6531: a last file that did not open is one source more, which `get_inputs` names after
        // this read returns, and the stream ends at it.
        let tail_source = tail_is_source && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some());
        let mut tags: Vec<Option<usize>> = if files.is_empty() {
            vec![None]
        } else {
            (0..files.len()).map(Some).collect()
        };
        if tail_source {
            tags.push(Some(files.len()));
        }
        // #8114: `--seq` reads with the streaming parser in its record-sequence mode. A fault is
        // raised to the program's `input` as under `--stream`, and the main loop warns of one it
        // pops and reads on (`seq_stream_warns`); under `--stream-errors` it is an event.
        if args.seq {
            window::note_route("seq-stream");
        }
        LAZY_STREAM_INPUTS.with(|slot| {
            *slot.borrow_mut() = Some(LazyStreamInputs {
                last_source: u32::try_from(
                    (locations.files().len() + usize::from(tail_source)).saturating_sub(1),
                )
                .unwrap_or(u32::MAX),
                files: tags,
                reader: crate::cli::jq_stream_errors::Reader::from_source_in(
                    Box::new(
                        crate::cli::jq_stream_errors::ChunkedSources::new(readers)
                            .with_tail(unopened_tail, tail_is_source),
                    ),
                    reader_model::ReadMode { seq: args.seq },
                ),
                raise_errors: !args.stream_errors,
            });
        });
        return Ok(Ok((Vec::new(), locations, None, Vec::new())));
    }

    // #7023: `-R` over a lone regular file reads its lines a window at a time, as the plain route
    // reads its documents; #7024: so does `-R` over standard input, and over several regular files,
    // each a window at a time and in turn. Anything the gate turns down is read whole below.
    if let Some(sources) = raw_windowed_sources(args, &files) {
        window::note_route("raw");
        let mut windows: Vec<Option<window::LineWindows>> = sources
            .into_iter()
            .map(|(reader, len, front)| {
                Some(window::LineWindows::new(
                    reader,
                    len,
                    lazy_window_bytes(),
                    front,
                ))
            })
            .collect();
        // The first file's first window now, as for one file; the others when the lines get there.
        let first = windows[0]
            .as_mut()
            .and_then(|first| first.next_window(None, report_input_read_failure))
            .map(raw_window_text)
            .unwrap_or_default();
        let mut texts = vec![(0, first)];
        texts.extend((1..windows.len()).map(|at| {
            let tag = u32::try_from(at).expect("a source for each file named");
            (tag, String::new())
        }));
        opened.clone_from(&files);
        let mut locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        // How the stream ends is settled when the producer gets there, from the lines it counted.
        locations.eof_tail = track_eof.then_some(EofTail {
            newlines: 0,
            unknown: true,
        });
        LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = Some(texts));
        LAZY_RAW_WINDOWS.with(|slot| *slot.borrow_mut() = Some(windows));
        return Ok(Ok((Vec::new(), locations, None, Vec::new())));
    }

    // #7024: several regular files a program reading `input`/`inputs` reads are each a lazy source
    // read a window at a time, in turn, as the lone source past its front is (#7023). The producer reads
    // a file when it gets to it, and a fault, or a number or literal a file ends in, hands the rest of
    // the stream to the eager reader there, which reads what is left of the files whole
    // ([`hand_off_later_sources`]). Anything the gate turns down is read whole below.
    if let Some(windows) = several_lazy_windowed_files(args, track_eof, &files) {
        window::note_route("inputs");
        #[cfg(test)]
        SEVERAL_WINDOWED_STARTS.with(|n| n.set(n.get() + 1));
        let sources = windows
            .into_iter()
            .map(|(windows, lead)| (String::new(), Vec::new(), LazyRest { windows }, lead))
            .collect();
        return Ok(Ok(defer_windowed_lazy_sources(&files, opened, sources)));
    }

    // #6451: a lone source the lazy route reads starts on the front of it, so the first document
    // does not wait for the whole file to be read and checked; the rest is read when the scan gets
    // there. A source the route turns down on that front is read whole here and goes on below.
    let mut read_whole: Option<Vec<u8>> = None;
    if lone_lazy_read(args, track_eof, &files) {
        match lone_lazy_start(&files) {
            Ok(LoneStart::Lazy {
                text,
                spans,
                rest,
                lead,
                lossy,
            }) => {
                #[cfg(test)]
                LONE_FRONT_STARTS.with(|n| n.set(n.get() + 1));
                let sources = vec![(text, spans, rest, lead)];
                let inputs = defer_windowed_lazy_sources(&files, opened, sources);
                if let Some(lossy) = lossy {
                    mark_lazy_lossy(lossy);
                }
                return Ok(Ok(inputs));
            }
            Ok(LoneStart::Read(bytes)) => read_whole = Some(bytes),
            Ok(LoneStart::BrokenMark(front)) => {
                opened.clone_from(&files);
                let tag = (!files.is_empty()).then_some(0);
                return Ok(Ok(model_read::read_whole_as_read(&[(tag, front)], &files)));
            }
            Ok(LoneStart::Declined) => {}
            // patchcov: coverage tolerate-line reason="untestable: stdin failing part-way"
            Err(e) => return Ok(Err(e)),
        }
    }

    // #7775: a `--seq` stream the `input` queue reads is walked as it is read, so a program that reads
    // its first records reads only the bytes they are in, as jq does: every value, fault and place is
    // the whole walk's. Anything the gate turns down is read whole below.
    if let Some(sources) = walked_seq_sources(args, track_eof, &files) {
        opened.clone_from(&files);
        let mut locations = InputLocations::new(input_names(&files));
        // How the stream ends is settled when the producer gets there.
        locations.eof_tail = Some(EofTail {
            newlines: 0,
            unknown: true,
        });
        LAZY_SEQ_WALKS.with(|slot| *slot.borrow_mut() = Some(WalkedSeqInputs::new(sources)));
        window::note_route("seq-walk");
        return Ok(Ok((Vec::new(), locations, None, Vec::new())));
    }

    // Collect raw input from files or stdin. Read as bytes and decode below
    // rather than through `read_to_string`, which refused the whole input on
    // a stray byte and reported it as a *read* failure when the read had in
    // fact succeeded (#1247).
    //
    // `files` is then the ones that opened (#5472): every source index below is a position in
    // it, and the `InputLocations` built from it, so a file that did not open takes no index.
    // A main input `read_file_bytes` couldn't open is jq's own exit-2 usage error (#3098),
    // reported here and left out; `opened` hands the caller the names that remain.
    // #6004: a file that would not open after the last one that did is read after it, so the
    // stream does not end where the last opened file does.
    let mut unopened_tail = false;
    // #7718: whether the last file is a directory, whose failed read jq 1.7.1 took for the last
    // refill, as for a file that did not open. jq 1.8.2 reads once more there (and says `Is a
    // directory`), which #7607 leaves to jq 1.7.1, so `--seq --stream` keeps 1.7.1's refills then.
    // (`any_open_failure` may not count it: a directory opens.)
    let mut last_is_directory = false;
    // #6620: the walk `seq_plain_json_inputs` made of this stream, with whether it recorded faults and
    // the length of the bytes it walked, when this read is of the same source.
    let mut handed: Option<HandedWalk> = None;
    // #6481: whether any input file failed to open, in the middle of the list or at its end.
    let mut any_open_failure = false;
    // #6589: the open failures a `--seq -s` read reports among its warnings, as jq's reader reaches
    // them ([`seq_slurp_places_failures`]).
    let mut held_open_failures: std::collections::VecDeque<(usize, InputFileOpenError)> =
        std::collections::VecDeque::new();
    // Whether a last directory was left to the read that reaches it (#6604): it fails the run
    // whether or not a read does, but only once the warnings have been placed among the others.
    let mut seq_directory_deferred = false;
    // #6591, #6676: whether a `--seq --stream -s` run holds its open failures to place them among
    // the warnings, as `--seq -s` does ([`seq_slurp_places_failures`]).
    let mut seq_stream_places_failures = false;
    // #6646, #6725: `--stream-errors` and `--seq --stream` read the text as one stream through jq's
    // streaming parser, which reads a file that did not open as an empty read. Not `--stream` alone
    // (read as JSON documents, #6680 for its chunked reader).
    // #6730: so does a slurp by the streaming parser (`-s --stream`, `-s --stream-errors`): each file
    // that did not open is one more read of the stream, an empty one, and the fault a token left open
    // across files ends in comes with the read of the last, not of the first.
    // #6773: so does `--seq -s --stream-errors` ([`seq_slurp_by_stream_errors`]).
    let failed_as_sources = (((plain_stream_errors(args) || seq_by_stream_reader(args))
        && !args.slurp)
        || slurp_by_stream_parser(args)
        || seq_slurp_by_stream_errors(args))
        && !args.validate;
    let (files, mut raw_bytes): OpenedInputs = if let Some(bytes) = read_whole {
        // Stdin is the one source with no file index.
        let tag = (!files.is_empty()).then_some(0);
        (files, vec![(tag, bytes)])
    } else if files.is_empty() {
        let pushed_back = STDIN_PUSHBACK.with(|slot| slot.borrow().is_some());
        match read_stdin_bytes() {
            Ok(b) => {
                if pushed_back && seq_stream_shape && !args.slurp {
                    take_seq_preread(PrereadSource::Stdin(&b), &mut handed);
                }
                (files, vec![(None, b)])
            }
            Err(e) => return Ok(Err(e)),
        }
    } else {
        let preread = (seq_stream_shape && !args.slurp)
            .then(|| take_seq_preread(PrereadSource::Files(&files), &mut handed))
            .flatten()
            .or_else(|| take_named_pushback(&files));
        let (files, raws, failures) = match preread {
            Some(prepared) => prepared,
            None => read_input_files(&files, failed_as_sources, stops_at_broken_mark(args)),
        };
        unopened_tail = failures.iter().any(|&(at, _)| at >= files.len());
        last_is_directory = ends_in_last_directory(&failures);
        if let Some(name) = unopened_tail_name(&failures, files.len()) {
            UNOPENED_TAIL_NAME.with(|tail| *tail.borrow_mut() = Some(name));
            LAST_VALUE_AT_TAIL.with(|at| {
                at.set(last_value_reaches_end_past_faults(
                    &raws,
                    args,
                    args.null_input || track_eof,
                ));
            });
            FAULT_AT_TAIL.with(|at| at.set(fault_reaches_end(&raws, args)));
        }
        any_open_failure = !failures.is_empty();
        if let Some(first) = failures.first() {
            let (at, failure) = (first.0, &first.1);
            // #6646: the main loop ends at the read of a directory that delivers the closer the file
            // before it held back, so a directory in the middle is the read it stops at; its
            // message is placed past it, where the reader moves on.
            // #6730: a slurp by the streaming parser reads a last directory in the call that closes
            // its array, so the loop has stopped by the time it would read what follows.
            // So does `--seq -s --stream-errors`, whose fault is an event of the stream as well.
            let held_back_at_directory = (failed_as_sources
                && (failure.kind == InputFileErrorKind::Directory { last: false }
                    || (slurp_by_stream_parser(args)
                        && failure.kind == InputFileErrorKind::Directory { last: true })))
                || (seq_slurp_by_stream_errors(args)
                    && failure.kind == InputFileErrorKind::Directory { last: true })
                // #6761: a last directory is read where it delivers the closer the file before it
                // held back, as one in the middle is: the loop stops there, short of a fault at the
                // end of the text.
                || (failed_as_sources
                    && seq_by_stream_reader(args)
                    && failure.kind == InputFileErrorKind::Directory { last: true })
                // #6732: and so does a last directory that takes the read delivering a closer the
                // file before it held back: the fault a token left open across files ends the text
                // in is then for the program's own reads, not the loop's.
                || (failed_as_sources
                    && plain_stream_errors(args)
                    && failure.kind == InputFileErrorKind::Directory { last: true }
                    && held_back_closer_before(args, &raws, &failures[0]));
            note_open_failure_at(at.saturating_sub(usize::from(held_back_at_directory)));
        }
        // #6475: under `-n` the program asks for each file as it goes, and says what it cannot
        // open when its read gets there. A slurp reads them all first, and so does a text that
        // does not end where a value does: its last token completes only at the end of the file,
        // which sends jq's reader on to the next one.
        // #6480: past the last file that opened, the read of a last value that completes only at
        // the end is placed at the missing file, so it reports what it reached itself.
        let last_value_at_tail = LAST_VALUE_AT_TAIL.with(std::cell::Cell::get);
        // #6602: `-R` needs no such test: a line that runs to the end of its file is read whole
        // from the next file, so the value carries that file's source index and the hook reports
        // the failure between them when a read of that line reaches it, not before. A read that
        // stops on an earlier line never gets there, as in jq. `--stream` and `--stream-errors`
        // place that tail themselves and keep the test.
        let raw_lines_read_whole = args.raw_input && !args.stream && !args.stream_errors;
        // A last failure that is not a source of its own (a directory) is reported by a read past
        // the end, which a fault raised first never makes: that stream keeps #6586's rule below.
        let unplaced_tail = failures.last().is_some_and(|&(at, _)| at >= files.len())
            && unopened_tail_name(&failures, files.len()).is_none();
        seq_readers_place_reads = seq_stream_shape && !args.slurp && !unplaced_tail;
        // #6643: a directory last beside a stream the `--seq` reader finds faults in: each fault says
        // whether it is at the end, for the hook to place the directory's read by (see
        // `SEQ_FAULT_ENDS`). Only the reader of the queue, which delivers them in this order.
        // #6661: `--seq --stream` and `--seq --stream-errors` take it too. The flags come from the
        // plain `--seq` walk, whose faults are not always the stream reader's (`12` at a record's
        // end is a fault there and the event `[[],12]` here), so a flag the reader never pops is
        // harmless but a fault only the walk sees, ahead of one at the end, would pop the wrong
        // one; `tests/jq_cli/i6661.rs` pins that shape.
        let seq_fault_ends_of_stream = if (args.null_input || track_eof)
            && !args.slurp
            && args.seq
            && !args.raw_input
            && args.input_dsv.is_none()
            && any_open_failure
            && unplaced_tail
        {
            seq_fault_ends(&raws, unopened_tail)
        } else {
            Vec::new()
        };
        // #6643: the reader's own faults stand in for the JSON text's rule of where a value ends: a
        // number at the end of the last file is the fault `Potentially truncated top-level numeric
        // value at EOF`, which the hook places by the fault's own read.
        // #6663: a JSON text that faults counts as ending cleanly too. Where its last token
        // completes is then the fault's to place along with the failures around it: the reads that
        // meet each fault go on past it, and the up-front route would stop at the first.
        // #7176: with no file that failed to open there is nothing to place (`all` over no failure is
        // true below), and `json_text_faults` is a walk of jq's parser model over every byte of
        // every file, so it is not asked.
        let ends_cleanly = failures.is_empty()
            || raw_lines_read_whole
            || !seq_fault_ends_of_stream.is_empty()
            || seq_readers_place_reads
            || json_text_faults(&raws, args)
            // #6732: `--stream-errors` places a program's reads of `input` the same way, so the
            // reads reach what the file before a failure left open, and a program that halts first
            // never does.
            || (plain_stream_errors(args) && track_eof)
            || failures.iter().all(|&(at, ref failure)| {
                // #6615: the reads place a directory given last ([`reach_last_directory`]).
                failure.is_last_directory()
                    // The last file with bytes before it: an empty one between sends the reader on
                    // too.
                    || (last_value_at_tail && at >= raws.len())
                    // #6657: under `-n` the program asks for each file as it goes. A failure with a
                    // file that opened after it is met by the read of the value that spans them
                    // (the last value of the file before it, which completes only in the next one),
                    // and a program that stops before that value never makes the read. So the
                    // reads place it, and only a failure at the tail (past every file that opened)
                    // still depends on how the last value ends, in the rule below.
                    // #6708: so does a program that reads `input` without `-n`, whose main loop
                    // reads the first value and stops one value past a failure.
                    || ((args.null_input || track_eof) && at < raws.len())
                    || raws
                        .iter()
                        .take(at)
                        .rev()
                        .find(|raw| !raw.is_empty())
                        .is_none_or(|raw| source_ends_cleanly(raw, args))
            });
        // #6525: so does a program that reads `input` without `-n`, whose main loop reads the first
        // file before the program does and stops one value past a failure. Every route that reads
        // `input` seeds the queue the hook reports from.
        // #6555, #6584: `-R` reads the lines of a `--seq` stream with its own reader, as it reads
        // any text, and the `--seq` readers place each read where the reader stands, a fault
        // included, so their reads reach the failures as a JSON stream's do. A stream they cannot
        // place the reads of is deferred only when it reads without a fault, as a JSON stream's
        // values are placed then; with nothing to report the walk is not worth its copy of the text.
        if (args.null_input || track_eof)
            && !args.slurp
            // #6585: `--input-dsv` reads its records through the queue the hook reports from; with
            // `--seq` it keeps the up-front route.
            && (args.input_dsv.is_none() || !args.seq)
            && (!args.seq
                || args.raw_input
                || seq_readers_place_reads
                || (any_open_failure
                    // #6610: a directory last is read only by a read past the end, which a fault
                    // before the end stops the program ahead of: jq's exit status is that fault's.
                    // A fault at the end is raised by that same read, which reaches the directory.
                    // #6643: the reader's faults are told apart one by one, for the reads of the
                    // queue; the streaming readers keep the rule of faults all before the end.
                    // #6588: the streaming readers (`read_seq`) still end the stream at the
                    // final buffer of the last file that opened (#6591), so for them an unopened
                    // file after it does not change what the walk calls clean.
                    && (seq_text_reads_clean(&raws, unopened_tail && !seq_by_stream_reader(args))
                        || !seq_fault_ends_of_stream.is_empty()
                        || (unplaced_tail
                            && seq_by_stream_reader(args)
                            && seq_faults_all_before_end(&raws, false)))))
            && ends_cleanly
        {
            // The `--seq` readers place their own faults: the JSON text's fault is not theirs.
            // A JSON text's fault; DSV reads no JSON, so none ends its text (#6585).
            // #7176: where the text's fault is only matters to a failure it places, so a run with no
            // failure does not walk the files for it.
            let fault_ends_text = !failures.is_empty()
                && args.input_dsv.is_none()
                && !seq_readers_place_reads
                && matches!(first_stream_fault(&raws), Some((_, true)));
            defer_open_failures(failures, fault_ends_text);
            SEQ_FAULT_ENDS.with(|ends| *ends.borrow_mut() = seq_fault_ends_of_stream.into());
        } else {
            // #6522: only the main loop reads, one value at a time, when nothing asks for more.
            let main_loop_only = !args.null_input
                && !args.slurp
                && (!track_eof || (args.seq && !PROGRAM_READS_INPUTS.with(std::cell::Cell::get)));
            let reached = open_failures_reached(&failures, &raws, args, main_loop_only).len();
            // The first fault of a `-n` slurp's text, which decides how its reads place the
            // failures (#6671): the slurp hands them the fault and then the array.
            // #7176: and only a failure it places makes it worth the walk.
            let slurp_fault = (args.slurp && args.null_input && !failures.is_empty())
                .then(|| first_stream_fault(&raws))
                .flatten();
            let text_faults = slurp_fault.is_some();
            if main_loop_only
                && (args.raw_input
                    || args.input_dsv.is_some()
                    || stream_errors_main_loop_places_failures(args, &failures[..reached], &raws))
                && !args.validate
            {
                // #6531: `-R`'s main loop reports a file when the line it reads comes from past it,
                // after the lines before. #6585: and `--input-dsv`'s, for a record. #6683: and
                // `--stream-errors`', which a program that halts first never reaches past.
                let mut failures = failures;
                failures.truncate(reached);
                defer_open_failures(failures, false);
            } else if fault_leaves_failures_to_reads(args, &failures, reached, text_faults) {
                // #6625: a `-n` run over a text that faults hands the fault to the first read
                // and then goes on: jq's reader reaches what follows the fault on the reads after
                // it, and a program that stops at the fault never does. So the failures past it
                // are for those reads to place, a last directory included (#6615).
                let fault_ends_text = matches!(slurp_fault, Some((_, true)));
                defer_open_failures(failures, fault_ends_text);
            } else if args.slurp && args.null_input && seq_by_stream_reader(args) {
                // #6676: under `-n` the program's `input` reads the stream, a fault it meets stops
                // the program before the failures after it, and a failure counts when a read
                // reaches the file, as for the stream that is not read by the stream reader. A
                // program that names `input` and never makes the read reports nothing.
                defer_open_failures(failures, false);
            } else if seq_stream_slurp_places_failures(args) {
                // #6676: a slurp reads them all in its first call, and every failure, a last
                // directory included, is held for the stream reader's warnings to place.
                held_open_failures = failures.into();
                seq_stream_places_failures = true;
            } else if args.slurp
                && (args.null_input || track_eof)
                && !seq_slurp_places_failures(args)
                // #6599: `--seq -s -n` defers every failure, a last directory included.
                && !seq_slurp_defers_failures(args)
                && ends_in_last_directory(&failures[..reached])
            {
                // #6604: a slurp that reads `input` asks for one more input after the array, and
                // jq's reader reads the directory then, so the read that finds the stream at its
                // end says `Is a directory`. A program that never makes that read does not.
                let mut failures = failures;
                failures.truncate(reached);
                let directory = failures.split_off(reached - 1);
                report_open_failures(&failures, open_failed);
                // It fails the run whether or not a read reaches it.
                *open_failed = true;
                leave_last_directory_to_slurp_read(directory);
            } else if seq_slurp_places_failures(args) {
                let mut failures = failures;
                // #6604, as above: a last directory is read by the extra input a program that
                // reads `input` asks for after the array, so it is left to that read. A stream the
                // `--seq` reader warns of at its end has no such read: the warning is raised by the
                // read that has been through the directory, and jq's main loop stops there with the
                // array lost (#6676).
                if track_eof
                    && ends_in_last_directory(&failures)
                    && !seq_fault_ends(&raws, unopened_tail)
                        .last()
                        .copied()
                        .unwrap_or(false)
                {
                    let directory = failures.split_off(failures.len() - 1);
                    leave_last_directory_to_slurp_read(directory);
                    seq_directory_deferred = true;
                }
                held_open_failures = failures.into();
            } else if seq_slurp_defers_failures(args) {
                // #6599: under `-n` nothing prints while the stream is read: the program's `input`
                // reads it, and a failure is for the read that reaches the file (a fault met
                // before it stops the program first). A last directory is read by the extra
                // `input` the array's read makes way for (#6604), as the plain slurp's is.
                defer_open_failures(failures, false);
                // #6676: each fault the slurp hands out says whether it is at the end, as for a
                // stream that is not slurped (#6643).
                SEQ_FAULT_ENDS.with(|ends| {
                    *ends.borrow_mut() = seq_fault_ends(&raws, unopened_tail).into();
                });
            } else if last_directory_left_to_reads(args, track_eof, &failures, reached) {
                // #6625: an earlier failure sent the run up front, which reports every failure
                // at once. The directory given last is still the reads' to place (#6615): jq says
                // `Is a directory` for it on the program's next read after the one that reaches
                // it, as it does with nothing before it, and the failures before it are said as
                // the reader moves past them, which this route already does.
                let mut failures = failures;
                let directory = failures.split_off(failures.len() - 1);
                report_open_failures(&failures, open_failed);
                let fault_ends_text = matches!(first_stream_fault(&raws), Some((_, true)));
                defer_open_failures(directory, fault_ends_text);
            } else if main_loop_only
                && failed_as_sources
                // #6755: every file may have opened, which leaves nothing to index.
                && failures.first().is_some_and(|first| {
                    matches!(first.1.kind, InputFileErrorKind::Directory { last: false })
                        && held_back_closer_before(args, &raws, first)
                })
            {
                // #6646: the main loop ends at the read of a directory that delivers the held-back
                // closer, which counts the failure and says nothing: the message comes on the
                // read after it, which is never made.
                *open_failed = true;
            } else {
                report_open_failures(&failures[..reached], open_failed);
            }
        }
        let mut raws: Vec<(Option<usize>, Vec<u8>)> = raws
            .into_iter()
            .enumerate()
            .map(|(idx, raw)| (Some(idx), raw))
            .collect();
        // #6646: a last file that did not open is the read the stream ends at, which a bare token
        // at the end of the file before it completes in: a source with no bytes of its own.
        if failed_as_sources && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some()) {
            raws.push((Some(files.len()), Vec::new()));
        }
        (files, raws)
    };
    opened.clone_from(&files);

    // JSON input mode is the only mode that runs the strict validator at all
    // -- `-R`, `--seq` and DSV never do, and must not start now.
    let json_input_mode = args.input_dsv.is_none() && !args.raw_input && !args.seq;
    // #6115: `--seq` with `--stream` or `--stream-errors` reads with jq's streaming parser in its
    // record-sequence mode: the program reads the events a record produces, not its document.
    let seq_by_stream_reader = seq_by_stream_reader(args);
    // #5498: plain `--stream`, under `-n`, reads the way `--stream-errors` does (jq's streaming
    // parser, which carries a token over a file boundary itself) and raises each fault as the
    // error jq raises; the rest of `--stream` keeps its own route for now.
    // `-s` (#5498) reads the same way, whether or not the program reads `input`: the array holds
    // the events, and the first fault is the error jq raises.
    let stream_by_reader =
        json_input_mode && args.stream && !args.stream_errors && (track_eof || args.slurp);
    // ADR-0033 step 5 (#7987): a plain JSON stream this route reads enters jq's reader model on a
    // trigger ([`model_read`]). Not under `--slurp`, `--stream` or `--stream-errors`, whose readers
    // are later steps', nor with a file that did not open, whose report the reads place.
    let model_route = json_input_mode
        && reads_plain_json(args)
        && !args.stream
        && !args.stream_errors
        && !args.slurp
        && track_eof
        && !any_open_failure
        && !unopened_tail
        && handed.is_none();
    // The triggers known before anything is read as JSON: a mark that is not whole, and several
    // sources not all UTF-8 (never read lazily). The model reads the whole input, as it was read.
    // (No closure is added to this function for the model: the link order names them by number.)
    let sources_utf8 = if model_route {
        model_read::sources_utf8(&raw_bytes)
    } else {
        None
    };
    if model_route && model_read::read_whole_on_trigger(&raw_bytes, sources_utf8) {
        return Ok(Ok(model_read::read_whole_as_read(&raw_bytes, &files)));
    }
    // What the model needs of the sources as read, should the loop below meet a trigger.
    let model_sources = model_read::SourcesAsRead::of(model_route, &raw_bytes);
    // `--seq` keeps the mark: its reader removes it as jq's does, and reacts to one that breaks off.
    // So does the stream reader (#7987, step 9b): the reader model matches the mark itself, its
    // share of the first read included.
    let stream_reader_reads = json_input_mode && (args.stream_errors || stream_by_reader);
    let bom_cuts = if json_input_mode && !stream_reader_reads {
        // #5291: jq skips a BOM at the start of its input.
        strip_leading_json_bom(raw_bytes.iter_mut().map(|(_, raw)| raw))
    } else {
        Vec::new()
    };
    // #7863: the plain reader (`--stream` has its own, #7603) that meets a mark broken off at the
    // front of the stream is in jq's fault for good, whichever source it breaks off in.
    if json_input_mode
        && reads_plain_json(args)
        && !args.stream
        && !args.stream_errors
        && bom_cuts.iter().all(|&cut| cut == 0)
    {
        let mut mark = crate::cli::front_matter::StreamBomMatch::default();
        let broken = raw_bytes.iter().any(|(_, raw)| mark.breaks_in(raw));
        BROKEN_MARK_STREAM.with(|flag| flag.set(broken));
    }
    // #4305: jq reads every input file as one byte stream, so a token still open at the end of
    // a file continues in the next one.
    // `--validate` is strict per file (an empty file is rejected too), so it reads the files as
    // written.
    // #5857: several files the lazy route may take, when every one is UTF-8 and `--validate` (strict
    // per file) is off. #6455: their stitch waits for the route to turn the stream down or hand its
    // rest to the eager reader, so a program that stops early does not scan every file but the last
    // whole: the files before the one a scan reaches are clean, with nothing open for the next.
    // The model's route asked it above, before the mark was cut, which changes no answer there: a
    // mark it reads is whole in one source, valid UTF-8 cut whole.
    let several_lazy = lazy_read_flags(args, track_eof)
        && raw_bytes.len() > 1
        && match sources_utf8 {
            Some(all) => all,
            None => raw_bytes
                .iter()
                .all(|(_, raw)| std::str::from_utf8(raw).is_ok()),
        };
    let mut seams = if several_lazy {
        vec![Seam::NONE; raw_bytes.len()]
    } else if json_input_mode && !args.validate && !args.stream_errors && !stream_by_reader {
        stitch_json_file_seams(
            raw_bytes.iter_mut().map(|(_, raw)| raw),
            track_eof,
            args.stream,
            &bom_cuts,
        )
    } else {
        Vec::new()
    };
    note_bom_leads(&mut seams, &bom_cuts, raw_bytes.len());

    // #1525: real jq warns on stderr when it drops a malformed --seq
    // record; succinctly silently ignored malformed records entirely
    // (RFC 7464's own recommended failure mode, #1243, still correct for
    // *output*) with no diagnostic. `!args.raw_input` and
    // `args.input_dsv.is_none()` matter: `-R` takes over raw-text
    // handling entirely (matching `slurp_eof_line` below's identical
    // priority), and DSV content read via `-s`/`-n 'inputs'` (the only
    // way DSV input reaches this function -- non-slurp DSV has its own
    // streaming path that bypasses `get_inputs` entirely) never contains
    // RFC 7464 records at all, so neither combination should ever trigger
    // this. `!args.null_input` matters too: under `-n` combined with a
    // filter that forces a real read (`force_read_under_null_input`, the
    // only way this function is even reached with `args.null_input` true),
    // real jq treats the condition `seq_no_rs_byte_warning` checks for as
    // a *fatal* error (exit 5), not a warning -- `input`/`inputs` raise it,
    // which the `-n` branch below seeds as a trailing parse error (#5636),
    // so the softer "ignoring parse error" wording is not printed there.
    //
    // The two arms are exactly disjoint: `seq_no_rs_byte_warning` answers
    // `Some` only for a stream with no RS byte anywhere, which is the one
    // case `jq_seq_reader` is not asked about (#1723). Raw bytes, before
    // the UTF-8 substitution below, because jq counts columns in bytes.
    // That same reader walk also answers `--seq -s`'s EOF-location
    // question, so it runs once here and is used twice -- a second pass
    // over the whole stream measured +15% on a 12 MB `--seq -s -c length`
    // (interleaved A/B, release, output-identity gated).
    let mut seq_slurp_position_lost = false;
    // #6481: whether the `--seq` walk printed a fault before the program runs.
    let mut seq_warned = false;
    // The raw walk's value ranges (`jq_seq_reader::SeqStreamWalk::values`,
    // #3247): the same pass that decides jq's warnings decides its values,
    // over the same raw bytes, to the stream's end as jq 1.8.2 reads it (#7718).
    // Empty for #1525's no-RS-byte stream, where nothing ever leaves
    // `WAITING_FOR_RS`: the warning arm runs no walk, and under `-n` the walk
    // finds no value but records the `Unfinished abandoned text` fault `input` raises
    // (#5636, #5640).
    let mut seq_values: Vec<(usize, usize)> = Vec::new();
    // And each value's `(source index, line)` from the same walk (#3250).
    let mut seq_value_locations: Vec<(usize, usize)> = Vec::new();
    // The walk's diagnostics, kept only where `input`/`inputs` raise them ([`seq_faults_queued`]):
    // each comes out in order with the values, where a plain run prints it as a warning.
    let mut seq_fault_errors: Vec<(usize, TrailingParseError)> = Vec::new();
    // #7987 step 10a: under `-s` the reader model's walk returns the array where jq 1.7.1's slurp loop
    // does, so what it meets after the array (#3201, #3003) is raised by the reads after it.
    let mut seq_after_array: Vec<(usize, TrailingParseError)> = Vec::new();
    // #6584: a last file that did not open is one more source to jq's `--seq` readers, an empty one
    // they stand at, line 0. The walk's own `Tail` (#6588) places jq 1.7.1's final buffer there for
    // the positions; this source is where what is read past it is placed: the fault at
    // the end of the text (#6531) and a value that completes only there.
    // #6599: `-s -n` reads the same stream through the program's `input`, so the fault at the end of
    // the text is raised there too.
    // #6676: so does a slurp by the stream reader: the source keeps its array open past the last
    // file that opened (a held-back closing event goes in it), and places the array at the failure,
    // so that a read of the array reaches it.
    if (seq_readers_place_reads
        || seq_slurp_defers_failures(args)
        || (seq_by_stream_reader && args.slurp)
        // #6724: `--validate` reads the files whole, so no failed file is a source of the stream
        // before this one (`failed_as_sources`), and the last of them is pushed here.
        || (args.validate && slurp_by_stream_parser(args)))
        && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some())
        // #6773: `--seq -s --stream-errors` has been given its tail by `failed_as_sources`, and a
        // second one would be one more read of the stream.
        && !(seq_slurp_by_stream_errors(args) && failed_as_sources)
    {
        raw_bytes.push((Some(files.len()), Vec::new()));
    }
    // #6589: whether jq's main loop stopped on a warning met after a file that did not open, so the
    // slurp hands over no array.
    let mut seq_slurp_stopped = false;
    let seq_warnings_apply = seq_stream_shape && !args.null_input && !seq_by_stream_reader;
    if seq_by_stream_reader {
        // The streaming reader finds the records and their faults itself.
    } else if seq_warnings_apply {
        // A *malformed* BOM is the one case where "no RS byte anywhere"
        // does not imply #1525's template: it costs jq a `parser_reset`
        // that leaves the parser reading rather than waiting for an RS, so
        // the reader owns that case too (#1723).
        seq_slurp_position_lost = match seq_no_rs_byte_warning(&raw_bytes) {
            Some(warning) => {
                seq_warned = true;
                if seq_slurp_places_failures(args) {
                    // #6589: the template is the EOF branch's report, met after every file.
                    seq_slurp_stopped =
                        report_held_open_failures(&mut held_open_failures, usize::MAX, open_failed);
                } else {
                    // #6555: a stream with no record separator holds no value, so jq's reader
                    // reads past every file before it warns at the end: each deferred failure
                    // comes first.
                    report_reached_open_failures(None, false);
                }
                eprintln!("{warning}");
                // #1525's arm prints its own template instead of the
                // reader's, but the location still needs the walk. A
                // stream with no RS byte anywhere yields nothing, so
                // this is the degenerate input, never the hot path --
                // and `seq_values` stays empty, correctly: nothing ever
                // leaves `WAITING_FOR_RS`, so no value can exist. Only
                // read under `-s` below, so the walk is skipped
                // otherwise.
                args.slurp && crate::cli::jq_seq_reader::slurp_eof_position_lost(&raw_bytes)
            }
            None => {
                // #6137: a program that reads `input`/`inputs` meets each fault as an input,
                // as under `-n`, so it is queued rather than printed here.
                let queue_faults = seq_faults_queued(args, track_eof);
                let ends = crate::cli::jq_seq_reader::source_ends(&raw_bytes);
                // #6620: the walk the clean check made is this one when it queued the same faults
                // over the same bytes, from a first source that opened; its warnings are queued as
                // faults, which this route's own would not have printed.
                let handed_walk = handed.take().filter(|handed| {
                    queue_faults
                        && handed.collect_faults
                        && !args.slurp
                        && !unopened_tail
                        && matches!(raw_bytes.as_slice(), [(_, only)] if only.len() == handed.len)
                });
                // ADR-0033 step 10a (#7987): a stream read whole is read by the reader model in its
                // `--seq` mode, as the windowed routes read what is not plain (step 8); the clean
                // check's walk handed on is the model's too ([`seq_stream_walked_as_plain_json_with`]).
                // (No closure is added to this function for the model: the link order names
                // them by number.)
                let walk = if let Some(HandedWalk { walk, .. }) = handed_walk {
                    *walk
                } else {
                    seq_whole_walk(
                        &raw_bytes,
                        args,
                        queue_faults,
                        (unopened_tail, files.len()),
                        &mut |warning, at| {
                            // #6589: jq's main loop reads no further after a warning once a file has
                            // failed to open.
                            if queue_faults || seq_slurp_stopped {
                                return;
                            }
                            // The source the warning was met in: a failure before it is reported
                            // first, as jq's reader opens the files in order.
                            let source = if at == crate::cli::jq_seq_reader::AT_EOF {
                                usize::MAX
                            } else {
                                ends.partition_point(|&end| end <= at)
                            };
                            seq_slurp_stopped = report_held_open_failures(
                                &mut held_open_failures,
                                source,
                                open_failed,
                            );
                            seq_warned = true;
                            eprintln!("{warning}");
                        },
                    )
                };
                seq_values = walk.values;
                seq_value_locations = walk.locations;
                seq_fault_errors = seq_fault_errors_of(walk.faults, &raw_bytes, args.slurp);
                seq_after_array = seq_fault_errors_of(walk.after_array, &raw_bytes, false);
                walk.slurp_position_lost
            }
        };
    } else if seq_stream_shape {
        // The only way this function still runs `build_seq_values` with
        // `seq_warnings_apply` false is `-n` forcing a real read: DSV and
        // `-R` are excluded from both gates identically. That combination
        // skips the warnings but still needs the values and `-s`'s
        // location, so it runs the walk here with a no-op sink.
        let walk = seq_whole_walk(
            &raw_bytes,
            args,
            true,
            (unopened_tail, files.len()),
            &mut |_, _| {},
        );
        seq_values = walk.values;
        seq_value_locations = walk.locations;
        // `input`/`inputs` raise what a plain run only warns about (#5640).
        seq_fault_errors = seq_fault_errors_of(walk.faults, &raw_bytes, args.slurp);
        seq_after_array = seq_fault_errors_of(walk.after_array, &raw_bytes, false);
        seq_slurp_position_lost = walk.slurp_position_lost;
    }

    // #6589: what the warnings did not reach is reached at the end of the read, unless a warning
    // stopped it first.
    if !seq_slurp_stopped && !seq_stream_places_failures {
        report_held_open_failures(&mut held_open_failures, usize::MAX, open_failed);
    }
    if seq_directory_deferred {
        *open_failed = true;
    }

    // Answered here, before the UTF-8 substitution below consumes
    // `raw_bytes`: the rule reads jq's own byte stream, and a substituted
    // byte changes both the offsets and the reader's own BOM verdict (see
    // the function's docs). `-R` takes over entirely from `--seq` for
    // raw-text mode, keeping the same priority the location has below.
    let seq_trailing_record_dropped = args.slurp && args.seq && !args.raw_input && {
        // Every `--seq` stream shape already walked above, `-n` included;
        // `--input-dsv` skips that walk but can still reach the location,
        // so it pays for its own here. The rule itself lives with the
        // reader:
        // `jq_seq_reader::SeqStreamWalk::slurp_position_lost`.
        if seq_stream_shape {
            seq_slurp_position_lost
        } else {
            crate::cli::jq_seq_reader::slurp_eof_position_lost(&raw_bytes)
        }
    };

    // #6115: the events `--seq --stream` reads, with the faults of the records as the warnings
    // jq's main loop prints for `--seq` (or, under `--stream-errors`, as events of their own).
    if seq_by_stream_reader {
        // A `--seq` run without `-s` gets each fault in its queue: `input` raises it, and the main
        // loop warns when it pops one (#5640, #6147). So does `-n -s`, whose program reads the
        // stream. Only `-s` without `-n` warns up front, a program that reads `input` included:
        // jq's main loop has read the whole slurp before it runs (#6676).
        let faults_as_inputs = args.null_input || (track_eof && !args.slurp);
        let read = crate::cli::jq_stream_errors::read_seq(
            &raw_bytes,
            args.slurp,
            args.stream_errors,
            // #7718: a failed last file's read is the last refill in both releases, and what jq 1.8.2
            // reads past a last directory is #7607's.
            unopened_tail || last_is_directory,
        );
        let mut locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        for &at in &read.locations {
            let (source, line) = stream_location(&raw_bytes, at);
            locations.push(source, line);
        }
        if track_eof && !args.slurp {
            locations.eof_tail = Some(EofTail {
                newlines: read.open_at_end.unwrap_or(0) as u64,
                unknown: read.open_at_end.is_none(),
            });
        }
        let mut resumed: Vec<(usize, TrailingParseError)> = Vec::new();
        let mut trailing_error = None;
        // #6676: a slurp that places its failures among the warnings lost the array where a
        // warning was met after one was reported, as the record reader's does (#6589). A fault
        // that is the call after the array's is met after every file, so it loses the array
        // beside any file that failed (#6481).
        let mut slurp_stopped = false;
        // #6700: but a stream that ends in an unfinished term, with every failure before the last
        // file that has bytes, is read through to its end before the failure is met again: jq
        // prints the array and never says the warning.
        let eof_term_after_failures = seq_stream_places_failures
            && args.slurp
            && !held_open_failures.is_empty()
            && raw_bytes
                .iter()
                .rposition(|(_, raw)| !raw.is_empty())
                .is_some_and(|last| {
                    // #6730: one read behind the last file with bytes (a file that did not open, a
                    // directory or an empty file) brings out the closing event that file held back,
                    // and the fault comes after the array; a second one is the read the fault is
                    // met in, inside the array. The source pushed for a last file that did not open
                    // is that file's read, not another.
                    let reads_behind = raw_bytes[last + 1..]
                        .iter()
                        .filter(|(source, _)| source.is_some_and(|source| source < files.len()))
                        .count()
                        + held_open_failures
                            .iter()
                            .filter(|(at, failure)| *at > last && !failure.is_directory())
                            .count();
                    held_open_failures.iter().all(|&(at, _)| at <= last) || reads_behind <= 1
                });
        let eof_term_dropped = |fault: &crate::cli::jq_stream_errors::SeqFault| -> bool {
            eof_term_after_failures
                && fault.after_array
                && fault.message.starts_with("Unfinished JSON term at EOF")
        };
        let array_lost = slurped_array_lost(
            args.slurp && !faults_as_inputs,
            any_open_failure,
            if seq_stream_places_failures {
                read.faults
                    .iter()
                    .any(|fault| fault.after_array && !eof_term_dropped(fault))
            } else {
                !read.faults.is_empty()
            },
        );
        for fault in read.faults {
            if faults_as_inputs {
                // `input`/`inputs` raise what a plain run only warns about (#5640).
                // #6788: the fault at the end of the text is met at a last file that did not open,
                // line 0, where the stream has closed and has no position of its own.
                let (source, line) = fault_is_at_eof(&fault.message)
                    .then(|| unopened_tail_location(&files))
                    .flatten()
                    .unwrap_or_else(|| stream_location(&raw_bytes, fault.location));
                resumed.push((
                    fault.before,
                    TrailingParseError {
                        error: EvalError::new(fault.message),
                        source: u32::try_from(source).unwrap_or(u32::MAX),
                        line: line as u64,
                        seq_warning: false,
                        as_parse_error: false,
                    },
                ));
            } else if !fault.after_array {
                if seq_stream_places_failures {
                    if slurp_stopped {
                        continue;
                    }
                    // The warning at the end of the text is raised by the read that has been
                    // through every file (#6676).
                    let source = if fault_is_at_eof(&fault.message) {
                        usize::MAX
                    } else {
                        stream_location(&raw_bytes, fault.location).0
                    };
                    let reported =
                        report_held_open_failures(&mut held_open_failures, source, open_failed);
                    slurp_stopped = args.slurp && reported;
                }
                eprintln!(
                    "{}",
                    crate::cli::jq_seq_reader::ignored_parse_error(&fault.message)
                );
            } else if slurp_stopped
                || (eof_term_dropped(&fault)
                    && !(track_eof && PROGRAM_PULLS_INPUTS.with(std::cell::Cell::get)))
            {
                // Never said (#6700): a warning stopped the loop first, so no program runs (#6676),
                // or the program cannot read it. One that names `input` is handed it, and says it
                // only if a read reaches it: the main loop never does, having read past the failure
                // for the array ([`main_loop_reads_on`]). `input_line_number` reads nothing, so it
                // is not handed it (#6774).
            } else if trailing_error.is_none() {
                // The warning of a call after the slurped array: jq prints it once the program
                // has run on the array, and has lost its position by then (#3201). Only one can
                // come after it: what follows the array is the events the last byte left pending
                // and the one report of the EOF branch.
                // #6788: but a last file that did not open is the read the program stands at when
                // it takes the fault, line 0, as it is for the array (`input_filename` names it).
                let at_tail = fault_is_at_eof(&fault.message)
                    .then(|| unopened_tail_location(&files))
                    .flatten();
                trailing_error = Some(TrailingParseError {
                    error: EvalError::new(fault.message),
                    source: at_tail.map_or(NO_SOURCE, |(source, _)| {
                        u32::try_from(source).unwrap_or(u32::MAX)
                    }),
                    line: at_tail.map_or(UNKNOWN_LINE, |(_, line)| line as u64),
                    seq_warning: true,
                    as_parse_error: false,
                });
            }
        }
        if seq_stream_places_failures && !slurp_stopped {
            // #6676: no warning stopped the loop, so a last directory is read by the extra input a
            // program that reads `input` asks for after the array (#6604).
            let reads_directory = args.slurp
                && track_eof
                && held_open_failures
                    .back()
                    .is_some_and(|(_, failure)| failure.is_last_directory());
            let last_directory = if reads_directory {
                held_open_failures.pop_back()
            } else {
                None
            };
            report_held_open_failures(&mut held_open_failures, usize::MAX, open_failed);
            if let Some(directory) = last_directory {
                leave_last_directory_to_slurp_read(vec![directory]);
                *open_failed = true;
            }
        }
        let (values, locations) = if array_lost || slurp_stopped {
            let files = locations.files().to_vec();
            (Vec::new(), InputLocations::new(files))
        } else {
            (read.values, locations)
        };
        return Ok(Ok((values, locations, trailing_error, resumed)));
    }

    // `--seq` keeps its raw bytes: its values are ranges into them, and
    // each is substituted on its own in `build_seq_values` (#3247). The
    // whole-document substitution below would rewrite bytes the reader
    // already decided on. Nothing else below reads a `--seq` source.
    let seq_raw = if seq_stream_shape {
        std::mem::take(&mut raw_bytes)
    } else {
        Vec::new()
    };

    // #5474: `--stream-errors` reads the bytes with jq's own streaming parser, which turns a fault
    // into an input of its own, so neither the document parse nor the `--stream` expansion below
    // can produce what the program reads.
    if (args.stream_errors || stream_by_reader) && json_input_mode {
        if args.validate {
            // The text past the mark jq skips at the front of the stream (#5291), which the reader
            // reads with it.
            let cuts = crate::cli::front_matter::stream_bom_cuts(
                raw_bytes.iter().map(|(_, raw)| raw.as_slice()),
            );
            for (at, (file_idx, raw)) in raw_bytes.iter().enumerate() {
                let filename = file_idx.map(|idx| input_display_name(&files[idx]));
                let text = &raw[crate::cli::front_matter::bom_cut_at(&cuts, at)..];
                validate_json_input(text, filename.as_deref())?;
            }
        }
        let mut locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        // #7603: a stream that opens with part of a byte-order mark and departs from it is
        // `Malformed BOM` before jq's parser reads a byte, on every read, with `--stream-errors`
        // too: there is no input. Under `-n` each `input` raises it (the reader's queue repeats
        // it); otherwise it is the main loop's parse error, whatever `-s` would have read.
        if crate::cli::jq_stream_errors::opens_with_malformed_bom(&raw_bytes) {
            if args.null_input {
                LAZY_STREAM_INPUTS.with(|slot| {
                    *slot.borrow_mut() = Some(LazyStreamInputs {
                        files: raw_bytes.iter().map(|(file, _)| *file).collect(),
                        last_source: u32::try_from(locations.files().len().saturating_sub(1))
                            .unwrap_or(u32::MAX),
                        reader: crate::cli::jq_stream_errors::Reader::from_source(Box::new(
                            crate::cli::jq_stream_errors::MemorySources::new(raw_bytes),
                        )),
                        raise_errors: true,
                    });
                });
                return Ok(Ok((Vec::new(), locations, None, Vec::new())));
            }
            let raised = crate::cli::jq_stream_errors::Reader::new(&raw_bytes[..])
                .next_yielded()
                .filter(|yielded| yielded.raised);
            if let Some(yielded) = raised {
                let (source, line) = stream_location(&raw_bytes, yielded.location);
                let trailing = TrailingParseError {
                    error: EvalError::new(yielded.error.unwrap_or_default()),
                    source: u32::try_from(source).unwrap_or(u32::MAX),
                    line: line as u64,
                    seq_warning: false,
                    as_parse_error: true,
                };
                return Ok(Ok((Vec::new(), locations, Some(trailing), Vec::new())));
            }
        }
        // #5498: the program reads its inputs through `input`/`inputs` (under `-n`) or the driver
        // loop pops them (a plain walk), and the reader hands them out as they are asked for, so a
        // stream of events is never held. Since #7571 that includes `--stream-errors` without `-n`.
        if track_eof && !args.slurp && (args.null_input || walk_by_stream_reader(args)) {
            LAZY_STREAM_INPUTS.with(|slot| {
                *slot.borrow_mut() = Some(LazyStreamInputs {
                    files: raw_bytes.iter().map(|(file, _)| *file).collect(),
                    last_source: u32::try_from(locations.files().len().saturating_sub(1))
                        .unwrap_or(u32::MAX),
                    reader: crate::cli::jq_stream_errors::Reader::from_source(Box::new(
                        crate::cli::jq_stream_errors::MemorySources::new(raw_bytes),
                    )),
                    raise_errors: stream_by_reader,
                });
            });
            return Ok(Ok((Vec::new(), locations, None, Vec::new())));
        }
        // #6005: under `-n` jq reads on the first `input`, so a fault is an input of its own: the
        // faults the slurp loop meets come first, one per call, then the array, then whatever the
        // loop left for the calls after it. A program that never asks for one prints its result.
        if args.slurp && args.null_input && stream_by_reader {
            let read = crate::cli::jq_stream_errors::read_for_deferred_slurp(
                &raw_bytes,
                unopened_tail || last_is_directory,
            );
            let place = |at| stream_location(&raw_bytes, at);
            let fault = |message: String, at: (usize, usize)| {
                let (source, line) = place(at);
                TrailingParseError {
                    error: EvalError::new(message),
                    source: u32::try_from(source).unwrap_or(u32::MAX),
                    line: line as u64,
                    seq_warning: false,
                    as_parse_error: false,
                }
            };
            let mut resumed: Vec<(usize, TrailingParseError)> = Vec::new();
            for (message, at) in read.before {
                resumed.push((0, fault(message, at)));
            }
            let mut values = vec![OwnedValue::array_from(read.array)];
            // #6730: with a last file that did not open, jq's reader goes on to it before the array
            // closes, so the array is read there (line 0) and its read reaches the failure.
            let (source, line) = if UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some()) {
                (files.len(), 0)
            } else {
                place(read.slurp_at)
            };
            locations.push(source, line);
            for item in read.after {
                match item {
                    crate::cli::jq_stream_errors::Afterwards::Value(value, at) => {
                        let (source, line) = place(at);
                        locations.push(source, line);
                        values.push(value);
                    }
                    crate::cli::jq_stream_errors::Afterwards::Fault(message, at) => {
                        resumed.push((values.len(), fault(message, at)));
                    }
                }
            }
            return Ok(Ok((values, locations, None, resumed)));
        }
        let mut read = if args.slurp {
            crate::cli::jq_stream_errors::read_for_slurp(
                &raw_bytes,
                stream_by_reader,
                unopened_tail || last_is_directory,
            )
        } else {
            crate::cli::jq_stream_errors::read(&raw_bytes)
        };
        // Without `--stream-errors` a fault is not an input: `-s` reads everything before it
        // runs the program, so the first one is the whole result (#5498), and the read stopped
        // there.
        if let (true, Some((message, (source, line)))) = (stream_by_reader, read.first_fault.take())
        {
            // #6061: jq closes the slurp array at the call that reads the closing refill (#7807:
            // jq 1.7.1's closed it at the call that consumed the last byte, so a bare token or a `,`
            // last in the input put the fault after the array), so a fault met by a later call
            // comes after the array, which holds the events read. A fault met before the array
            // closes is the whole result.
            // #6481: with a file that did not open after the last one that did, the call that
            // consumes the last byte is not the last call: jq's reader goes on to the missing
            // file, and the fault is met before the array closes, so it is the whole result.
            // #6730: the failed file is a source of the read ([`slurp_by_stream_parser`]), so the
            // reader places the fault itself: before the array's last call it is the whole result,
            // and after it (behind a closing event the file before the failure held back) it is not.
            if args.slurp {
                let deferred = crate::cli::jq_stream_errors::read_for_deferred_slurp(
                    &raw_bytes,
                    unopened_tail || last_is_directory,
                );
                if deferred.before.is_empty() {
                    let place = |at| stream_location(&raw_bytes, at);
                    let (array_source, array_line) = place(deferred.slurp_at);
                    locations.push(array_source, array_line);
                    let mut values = vec![OwnedValue::array_from(deferred.array)];
                    let mut trailing_error = None;
                    for item in deferred.after {
                        match item {
                            crate::cli::jq_stream_errors::Afterwards::Value(value, at) => {
                                let (source, line) = place(at);
                                locations.push(source, line);
                                values.push(value);
                            }
                            // #6485: jq's main loop reads no further once a file has failed to
                            // open, and the fault comes from a read after the array.
                            crate::cli::jq_stream_errors::Afterwards::Fault(..)
                                if any_open_failure
                                    && !PROGRAM_READS_INPUTS.with(std::cell::Cell::get) =>
                            {
                                break;
                            }
                            crate::cli::jq_stream_errors::Afterwards::Fault(message, at) => {
                                let (source, line) = place(at);
                                trailing_error = Some(TrailingParseError {
                                    error: EvalError::new(message),
                                    source: u32::try_from(source).unwrap_or(u32::MAX),
                                    line: line as u64,
                                    seq_warning: false,
                                    as_parse_error: true,
                                });
                                break;
                            }
                        }
                    }
                    return Ok(Ok((values, locations, trailing_error, Vec::new())));
                }
            }
            return Ok(Err(MalformedJsonError::new(EvalError::new(message))
                .at_stream_fault(source, line)
                .into()));
        }
        // The slurp read keeps the last few locations only: more values after the array than that
        // (none seen) are read again with all of them.
        if args.slurp && read.inside < read.locations_from {
            read = crate::cli::jq_stream_errors::read_whole_slurp(
                &raw_bytes,
                unopened_tail || last_is_directory,
            );
        }
        let mut values = read.values;
        let mut value_locations = read.locations;
        // `--slurp` closes its array at the call that reads jq 1.8.2's closing refill
        // ([`jq_stream_errors::slurp`], #7523, #7807), so what that call left behind comes out
        // after the array as inputs of their own.
        let inside = read.inside;
        let after_array = args.slurp.then(|| {
            let outside = values.split_off(inside);
            let outside_locations = value_locations.split_off(inside - read.locations_from);
            let (source, line) = read.slurp_at;
            values = vec![OwnedValue::array_from(std::mem::take(&mut values))];
            value_locations = vec![(source, line)];
            (outside, outside_locations)
        });
        if let Some((outside, outside_locations)) = after_array {
            values.extend(outside);
            value_locations.extend(outside_locations);
        }
        // #6591: the fault event at the end of the text is read at a last file that did not open,
        // line 0, as the JSON reader's fault is (#6480).
        // #6775: a `-n` slurp reads that event as an input of its own, after the array.
        let fault_at_tail = (!args.slurp || args.null_input)
            && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some())
            && values.last().is_some_and(is_eof_fault_event);
        // #6775: a `-n` slurp over a last directory leaves the directory to the read that finds the
        // stream at its end (#6604). A fault event at the end of the text is that read: jq's reader
        // went past the last file to find the token still open, so it has been through the
        // directory and says so there, where the event read as a value of the first file would not.
        let fault_at_directory = args.slurp
            && args.null_input
            && SLURP_DIRECTORY_READ.with(std::cell::Cell::get)
            && values.last().is_some_and(is_eof_fault_event);
        let directory_at = fault_at_directory
            .then(|| {
                PENDING_OPEN_FAILURES.with(|pending| {
                    pending
                        .borrow()
                        .back()
                        .filter(|(_, failure)| failure.is_last_directory())
                        .map(|&(at, _)| at)
                })
            })
            .flatten();
        debug_assert_eq!(
            values.len(),
            value_locations.len(),
            "one location per value"
        );
        let last = value_locations.len().saturating_sub(1);
        for (index, &at) in value_locations.iter().enumerate() {
            let (source, line) = if fault_at_tail && index == last {
                (files.len(), 0)
            } else if let (Some(directory), true) = (directory_at, index == last) {
                (directory, 0)
            } else {
                stream_location(&raw_bytes, at)
            };
            locations.push(source, line);
        }
        if track_eof && !args.slurp {
            locations.eof_tail = Some(EofTail {
                newlines: read.open_at_end.unwrap_or(0) as u64,
                unknown: read.open_at_end.is_none(),
            });
        }
        return Ok(Ok((values, locations, None, Vec::new())));
    }

    // #4303: how the stream ends, read only by an `input`/`inputs` that runs
    // past it, so only a program using them pays the scan of the last source.
    // From the bytes as read, before the UTF-8 substitution below turns an
    // invalid byte into a three-byte U+FFFD: jq's 4095-byte reads count the
    // file's own bytes. `--slurp` answers `<unknown>` regardless, JSON `--seq`
    // keeps its own record-boundary rules (#2947, #3003), and DSV has no jq
    // oracle.
    let records_eof = track_eof && !args.slurp && !seq_stream_shape && args.input_dsv.is_none();
    // #5661: a stream that may take the lazy route defers this until that route has decided. Its
    // spans answer it without the strict scan (`EofTail::of_clean_source`), and the scan runs
    // only if the route turns the stream down, or here, over the bytes as read, for a stream
    // that is not UTF-8.
    // #5857: several files take it as `several_lazy` admits them, so the bytes as read are the text
    // the route holds.
    let lazy_candidate =
        records_eof && json_input_mode && !args.stream && (raw_bytes.len() == 1 || several_lazy);
    let mut eof_tail = (records_eof && !lazy_candidate).then(|| {
        let sources: Vec<&[u8]> = raw_bytes.iter().map(|(_, raw)| raw.as_slice()).collect();
        EofTail::of(&sources, args.raw_input, &seams, args.stream)
    });

    // All reads happen first, then decoding: a later file's read error still
    // outranks an earlier file's content error, as it did before.
    let mut raw_inputs: Vec<(Option<usize>, String)> = Vec::with_capacity(raw_bytes.len());
    // #5964: the files the substitution changed, as read. A source nothing changed has none.
    let mut lossy_sources: Vec<Option<LossySource>> = Vec::with_capacity(raw_bytes.len());
    for (pos, (file_idx, raw)) in raw_bytes.into_iter().enumerate() {
        let mut lossy = None;
        // `String::from_utf8`, not `String::from_utf8_lossy(&raw).into_owned()`:
        // the latter allocates and copies the whole document even when it is
        // valid, because the `Cow` it returns is `Borrowed` and `into_owned`
        // must then clone it -- measured (pinned hardware, interleaved A/B)
        // as the dominant cost of #1247's whole diff, +9.47% median on a
        // cheap navigation query on x86_64. Taking ownership of the buffer
        // that already exists makes the valid path allocation-free.
        let raw = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(e) => {
                // The substitution below is jq's own behaviour for a
                // non-UTF-8 document (see `utf8_lossy_document`), but it must
                // not run *before* `--validate` (#1247): repairing the
                // document first left the strict validator -- whose whole job
                // is to reject exactly this -- with nothing to find, so
                // `sjq --validate` exited 0 where `succinctly json validate`
                // on the same file still exits 1. `validate_json_input` fails
                // on any input that reaches here, so the substitution after
                // it is unreachable in JSON mode; it stays for the modes that
                // never validate.
                if args.validate && json_input_mode {
                    let filename = file_idx.map(|idx| input_display_name(&files[idx]));
                    validate_json_input(e.as_bytes(), filename.as_deref())?;
                }
                if lazy_candidate {
                    eof_tail = Some(EofTail::of(&[e.as_bytes()], false, &seams, false));
                }
                if args.raw_input && !args.slurp {
                    // #1742: real jq's non-slurp `-R` applies this
                    // end-of-buffer-relative fixup (#1717) per *line*, not
                    // once over the whole document -- splitting the raw
                    // bytes on `b'\n'` first, before substituting, is safe
                    // even amid invalid UTF-8: `\n` (0x0A) can never appear
                    // as a multi-byte sequence's own continuation byte, so
                    // this never risks splitting one mid-sequence. Joining
                    // back on `"\n"` reproduces the original byte layout
                    // exactly (including a trailing newline, which
                    // `split`'s own trailing-empty-segment already accounts
                    // for) -- `raw.lines()` further down re-splits this
                    // same way, so it sees corrected content at unchanged
                    // line boundaries. Slurp mode (`-s`) keeps whole-buffer
                    // substitution below, matching real jq there too.
                    substitute_raw_lines(e.into_bytes())
                } else if args.input_dsv.is_none() && !args.raw_input {
                    // #1743: JSON-shaped input (plain documents, `--slurp`
                    // and `--seq` alike) gets jq's own per-JSON-string
                    // substitution scope. Deliberately *not* gated on
                    // `json_input_mode`, which excludes `--seq` -- `--seq`
                    // input is still JSON text, just RS-separated, and real
                    // jq scopes the substitution to each string there too
                    // (oracle-verified). The two cases this branch must not
                    // capture are the ones left in the `else` below.
                    let (substituted, edits) =
                        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(
                            e.as_bytes(),
                        );
                    if let Some(seam) = seams.get_mut(pos) {
                        *seam = std::mem::take(seam).after_substitution(e.as_bytes().len(), &edits);
                    }
                    lossy = Some(LossySource::new(e.into_bytes(), edits));
                    substituted
                } else {
                    // `--raw-input --slurp` (the non-slurp `-R` took the
                    // per-line branch above) is genuinely whole-buffer in
                    // real jq -- the entire input is one string, so the
                    // buffer's own end *is* that string's end
                    // (oracle-verified). DSV input is not JSON at all: its
                    // strings are `""`-escaped, not backslash-escaped, so a
                    // JSON string scanner would mis-segment it.
                    succinctly::text::utf8::substitute_invalid_utf8_jq_style(e.as_bytes())
                }
            }
        };
        raw_inputs.push((file_idx, raw));
        lossy_sources.push(lossy);
    }

    debug_assert!(seams.is_empty() || seams.len() == raw_inputs.len());
    let mut locations =
        InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
    locations.eof_tail = eof_tail;

    // `--slurp`'s single combined value has no content of its own to name a
    // line in -- jq instead names the *last source*'s own newline count at
    // EOF (#1520), computed here from the last source (`seq_raw`'s under
    // `--seq`, `raw_inputs`' otherwise) while it's still whole,
    // before either branch below consumes it, and only when slurping: every
    // ordinary invocation would otherwise pay this O(n) scan of the last
    // input for a value neither branch below ever reads. `line_at(bytes,
    // bytes.len())` is exactly this count: its trailing-lookahead byte is
    // always out of bounds at `end == bytes.len()`, so it degenerates to a
    // plain newline count -- the same one-off, single-lookup use its own
    // doc comment describes, not `LineCounter`'s repeated-increasing-offset
    // case. `None` when `--seq`'s trailing record was truncated/malformed
    // and silently dropped (#1542): real jq's own incremental parser loses
    // its EOF position entirely for a record it never finished reading,
    // where a malformed record earlier in the stream (one a later valid
    // record resyncs after) still reports normally. `-R` takes over
    // entirely from `--seq` for raw-text mode (matching the `-R -s` branch
    // below, which never RS-splits either) -- `!args.raw_input` here keeps
    // that same priority for the location, oracle-verified: `-R --seq -s`
    // on a truncated trailing record still reports its plain newline count,
    // not `<unknown>`.
    let last_source: Option<&[u8]> = if seq_stream_shape {
        seq_raw.last().map(|(_, raw)| raw.as_slice())
    } else {
        raw_inputs.last().map(|(_, raw)| raw.as_bytes())
    };
    let slurp_eof_line: Option<usize> = if args.slurp {
        last_source.and_then(|raw| {
            // #1550: the drop check reads across every file as one stream,
            // not just `raw_inputs.last()` alone -- a truncated record's
            // own opening RS byte and its closing/disambiguating bytes can
            // live in different files. Computed above, where the raw bytes
            // still exist.
            if seq_trailing_record_dropped {
                None
            } else {
                // Its own lines, without a token moved onto it (#4316).
                let own = seams.last().map_or(raw, |seam| seam.own(raw));
                Some(line_at(own, own.len()))
            }
        })
    } else {
        None
    };

    // jq -R -s: the entire input (all files concatenated) becomes a single
    // string; no line splitting and no array wrap.
    if args.raw_input && args.slurp && args.input_dsv.is_none() {
        // The first input's buffer becomes the string, and the rest are appended to it once,
        // so a single input is moved and not copied: the run held two copies of its text where
        // jq holds about 1.6 (#7260).
        let rest: usize = raw_inputs.iter().skip(1).map(|(_, raw)| raw.len()).sum();
        let mut sources = raw_inputs.iter_mut().map(|(_, raw)| raw);
        let mut combined = sources.next().map(std::mem::take).unwrap_or_default();
        // #7576: room for several files' text that cannot be had is jq's `cannot allocate memory`.
        if combined.try_reserve_exact(rest).is_err() {
            abort_cannot_allocate(); // patchcov: coverage tolerate-line reason="a run that aborts writes no coverage profile (#7576)"
        }
        for raw in sources {
            combined.push_str(raw);
        }
        // `slurp_eof_line`'s only `None` case is gated on `!args.raw_input`
        // above, which this branch's own `args.raw_input` guard rules out
        // here -- so `slurp_eof` always returns `Some` in this branch, but
        // the `match` still handles `None` explicitly (rather than
        // `.unwrap()`) to stay correct if that gate's condition ever
        // changes, matching this codebase's convention for exhaustive-but-
        // currently-dead defensive arms (#1064).
        take_unopened_tail(&mut locations);
        let at = match locations.slurp_eof(slurp_eof_line) {
            Some((src, line)) => locations.resolve(src, line),
            None => InputLocation::unknown(),
        };
        return Ok(Ok((
            vec![OwnedValue::String(combined.into())],
            InputLocations::single_at_end(at, locations.unopened_tail),
            None,
            Vec::new(),
        )));
    }

    // Process based on input mode
    let mut values = Vec::new();
    let mut resumed_errors: Vec<(usize, TrailingParseError)> = seq_fault_errors;
    // #6019: whether `-n -s` read a stream with a fault the resuming way (below).
    let mut resume_slurp_done = false;
    let mut trailing_error: Option<TrailingParseError> = None;
    // #7987 step 10a: a fault the reader model's `--seq -s` walk met after the array. Under `-n` the
    // program's `input` raises it after the array; otherwise jq's main loop says it once the program
    // has run on the array, by when its position is lost (#3201), and only the first can come.
    for (_, fault) in seq_after_array {
        if args.null_input {
            resumed_errors.push((1, fault));
        } else if trailing_error.is_none() {
            trailing_error = Some(TrailingParseError {
                source: NO_SOURCE,
                line: UNKNOWN_LINE,
                seq_warning: true,
                ..fault
            });
        }
    }

    // `--seq` (RFC 7464, #1571) and raw-input (`-R`, #1809): both can
    // genuinely join content across a file boundary -- real jq's own
    // reader treats every file as one continuous byte stream for parsing
    // purposes (unrelated to whether `-s` is also passed: `-s` only
    // changes what happens to the *values* afterward, not how records/lines
    // are delimited) -- so both handle the whole file list at once via
    // [`build_seq_values`]/[`build_raw_input_values`] rather than per file
    // inside the loop below. Plain JSON keeps the per-file loop: a token
    // open where one file ends is moved onto the next file up front
    // ([`stitch_json_file_seams`], #4305), so each file is a run of whole
    // tokens by the time it gets here. DSV rows are
    // line-oriented and unverified either way (no jq DSV oracle to check
    // against), so they also keep the per-file loop -- including when
    // combined with `-R` (`args.raw_input && args.input_dsv.is_some()`),
    // which the DSV branch inside the loop already takes over first.
    // #6500: a stream read through the `input` queue (every non-slurped `--seq` run, #6147) turns
    // each record into its value when the queue is asked for it, as `-R`'s lines are. The values
    // of the whole stream held ten times its size. What `lazy` would have to place at a last file
    // that did not open (#6480, #6531), or defer past the array (#3201), keeps the eager route.
    let seq_lazy = seq_stream_shape
        && !args.slurp
        && track_eof
        && !any_open_failure
        && trailing_error.is_none()
        && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_none())
        && !lazy_route_forced_off();
    if seq_lazy {
        // The end of the stream is where an `input` that runs past it names its source (#6146).
        locations.eof_tail = Some(seq_eof_tail(&seq_raw, &seq_values));
        LAZY_SEQ_INPUTS.with(|slot| {
            *slot.borrow_mut() = Some(LazySeqInputs::new(
                seq_raw,
                std::mem::take(&mut seq_values),
                &seq_value_locations,
                std::mem::take(&mut resumed_errors),
            ));
        });
    } else if seq_stream_shape {
        values = build_seq_values(
            &seq_raw,
            &seq_values,
            &seq_value_locations,
            &mut locations,
            args.slurp,
        );
        if !args.slurp {
            debug_assert_eq!(locations.len(), values.len(), "one location per value");
            // #6146: where an `input` that runs past the end of the stream names its source. jq's
            // rule is the one for plain JSON (#4303), with the values the `--seq` reader yielded:
            // the position is lost when the read that reached the end of input completed the
            // stream's last value, and is the last source's newline count otherwise, a stream
            // with no value at all included.
            if track_eof {
                locations.eof_tail = Some(seq_eof_tail(&seq_raw, &seq_values));
            }
        }
    } else if args.raw_input && args.input_dsv.is_none() {
        // Never reached with `args.slurp`: `-R -s` without `--input-dsv`
        // already returned early above this point.
        if !args.stream && !lazy_route_forced_off() {
            // #5857: each line becomes a string when the program reads it, as a JSON document
            // does (#5661). The end of the stream was recorded above, from the bytes as read.
            // #6437: and when the main loop gets to it, for a program that reads no `input`: a
            // string per line built up front held 3.5x the file.
            LAZY_RAW_INPUTS.with(|slot| {
                *slot.borrow_mut() = Some(
                    raw_inputs
                        .into_iter()
                        .map(|(file_idx, raw)| {
                            (
                                u32::try_from(file_idx.unwrap_or(0)).unwrap_or(u32::MAX),
                                raw,
                            )
                        })
                        .collect(),
                );
            });
        } else {
            values = build_raw_input_values(&raw_inputs, &mut locations);
            debug_assert_eq!(locations.len(), values.len(), "one location per value");
        }
    } else {
        // Where the next file starts in jq's input, which reads every file as one stream; only
        // the depth limit's message reads it (#5497). The files are consumed as they are read,
        // so this is the one count made ahead of a refusal: a newline count of each file but
        // the last, on a route that already decodes every byte of each, and none at all where
        // no message can read it (`--stream`, DSV).
        if let Some(delimiter) = args.input_dsv {
            join_dsv_records_across_files(&mut raw_inputs, dsv_config(delimiter).quote_char);
        }
        let last = raw_inputs.len().saturating_sub(1);
        LAZY_JSON_INPUTS.with(|slot| *slot.borrow_mut() = None);
        LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = None);
        LAZY_STREAM_INPUTS.with(|slot| *slot.borrow_mut() = None);
        let mut lazy_inputs = false;
        // ADR-0033 step 5: what the loop read of each source, for the model to be entered after it
        // should it meet a trigger.
        let mut model_files: Vec<model_read::EagerFile> = Vec::new();
        // #8082: a source of `model_files` met a trigger.
        let mut model_triggered = false;
        let counts_files = !args.stream && args.input_dsv.is_none();
        let mut next_file = StreamOrigin::ALONE.file;
        // #5857: a clean stream of several files converts each document when the program reads
        // it, as a single file does. One file the route turns down sends them all to the loop
        // below, with the end of the stream read from the files' bytes up front.
        let several = lazy_candidate && raw_inputs.len() > 1;
        let mut start = if several {
            lazy_json_sources(&raw_inputs, None)
        } else {
            SeveralStart::Eager
        };
        // A first file whose start runs into the next one is read after the stitch, which the route
        // then takes as the eager loop would have (#5857).
        let mut stitched = false;
        if matches!(start, SeveralStart::Stitch) {
            stitch_json_texts(&mut raw_inputs, &mut seams, track_eof, args.stream);
            stitched = true;
            start = lazy_json_sources(&raw_inputs, Some(&seams));
        }
        let mut raw_inputs = match start {
            SeveralStart::Lazy(tail, scans) => {
                locations.eof_tail = Some(tail);
                // #6450, #6455: each file goes on scanning as the program reads it. Where a file
                // starts in jq's input is counted when the producer moves on to it.
                let last_source = locations.last_src();
                for (pos, ((file_idx, raw), (spans, more_from))) in
                    raw_inputs.into_iter().zip(scans).enumerate()
                {
                    let seam = if stitched {
                        seams.get(pos).cloned().unwrap_or_default()
                    } else {
                        // The BOM's lead is no stitch (#7569).
                        Seam {
                            lead: seams.get(pos).map_or(0, |seam| seam.lead),
                            ..Seam::NONE
                        }
                    };
                    let more = more_from.map(|(scanned_to, chunks)| LazyMore {
                        scanned_to,
                        chunks,
                        seams: vec![seam.clone()],
                        last_source,
                        last_span: None,
                        recorded_tail: None,
                        rest: None,
                        // #7987 step 7b: a later fault is read by jq's reader model too.
                        model: model_route,
                        sync_before: None,
                    });
                    defer_lazy_start(
                        std::rc::Rc::new(raw),
                        spans,
                        file_idx.unwrap_or(0),
                        seam,
                        more,
                    );
                    if pos == last {
                        mark_lazy_stream_end(!unopened_tail);
                    }
                    if stitched {
                        mark_lazy_stitched();
                    }
                }
                lazy_inputs = true;
                Vec::new()
            }
            SeveralStart::Stitch | SeveralStart::Eager => raw_inputs,
        };
        if several && !lazy_inputs {
            // Turned down: the stitch and the end of the stream this stream's deferral skipped.
            if !stitched {
                stitch_json_texts(&mut raw_inputs, &mut seams, track_eof, args.stream);
            }
            let sources: Vec<&[u8]> = raw_inputs.iter().map(|(_, raw)| raw.as_bytes()).collect();
            locations.eof_tail = Some(EofTail::of(&sources, false, &seams, false));
        }
        // #6019: under `-n -s` jq reads on the first `input`, so a stream with a fault is read the
        // way the resuming route reads it (the faults are inputs, the documents after them are
        // read), and the faults then come out ahead of the array. A clean stream, or a program
        // that does not read inputs, keeps the single parse. (`track_eof` is set only for a program
        // that reads inputs, so the probe parse is paid by `-n -s` with `input`/`inputs` alone.)
        let resume_slurp = args.slurp
            && args.null_input
            && track_eof
            && !args.stream
            && !args.seq
            && args.input_dsv.is_none()
            && raw_inputs
                .iter()
                .any(|(_, raw)| parse_json_stream_prefix(raw, None).1.is_some());
        resume_slurp_done = resume_slurp;
        for (pos, (file_idx, raw)) in raw_inputs.into_iter().enumerate() {
            let src = file_idx.unwrap_or(0);
            let file_start = next_file;
            // #5964: jq counts the bytes it read, not the text the substitution made of them.
            let lossy = lossy_sources.get(pos).and_then(Option::as_ref);
            if counts_files && pos < last {
                next_file = advance_position(
                    next_file,
                    lossy.map_or(raw.as_bytes(), |lossy| &lossy.original),
                );
            }
            // `--stream` reads with jq's streaming parser, which has no depth limit.
            let origin = |before| {
                (!args.stream).then_some(StreamOrigin {
                    file: file_start,
                    before,
                    read: lossy.map(|lossy| lossy.original.as_slice()),
                })
            };
            // #4316: the bytes a stitched file starts with came from the previous file, so
            // its lines start after them.
            let seam = seams.get(pos).cloned().unwrap_or_default();
            // #8082: past a trigger jq's reader model reads the rest of the input, so the loop reads
            // none of it as JSON; a later source only gives the model its text.
            if model_triggered {
                model_files.push(model_read::EagerFile::unread(
                    std::rc::Rc::new(raw),
                    seam.base,
                    values.len(),
                ));
                continue;
            }

            if let Some(delimiter) = args.input_dsv {
                // DSV input: each row becomes a JSON array of strings
                let parsed = parse_dsv_input(&raw, delimiter);
                // One row per line (approximate for embedded newlines; jq has no
                // DSV input mode, so there is no oracle to match here). Skipped
                // under `--slurp` (#1541): the combined array's own location
                // comes from `slurp_eof_line` above, not from any of these
                // per-value entries, which `get_inputs` discards wholesale when
                // it replaces `locations` with `InputLocations::single` below.
                if !args.slurp {
                    for line in 1..=parsed.len() {
                        locations.push(src, line);
                    }
                }
                values.extend(parsed);
            } else {
                // JSON input: validate first if --validate is set
                if args.validate {
                    let filename = file_idx.map(|idx| input_display_name(&files[idx]));
                    validate_json_input(raw.as_bytes(), filename.as_deref())?;
                }
                // #4311: a program using `input`/`inputs` sees jq resume after
                // a parse error, at the read after the one that met the fault.
                if track_eof && (!args.slurp || resume_slurp) {
                    // #5661: one clean plain-JSON source converts each document when the
                    // program reads it, so `first(inputs)` neither parses nor holds the rest.
                    // Anything unusual (an error, a BOM, a deep document) takes the route below.
                    // Each document's line is counted when it is read, and the end of the
                    // stream comes from its spans (#5661, `EofTail::of_clean_source`). Without
                    // `-n` the driver loop pops its inputs from the same queue the program's
                    // `input` does, so it takes the route too (#5855).
                    // A stream that turns malformed after a clean start keeps that start lazy
                    // and the eager loop below reads it from the end of the last lazy document
                    // (#5853).
                    let mut lazy_prefix: Option<Vec<(usize, usize)>> = None;
                    if !args.stream && !args.slurp && pos == 0 && last == 0 {
                        let scan = if lazy_route_forced_off() {
                            LazyChunk {
                                spans: Vec::new(),
                                end: ChunkEnd::Fault,
                                open_tail: false,
                            }
                        } else {
                            lazy_json_scan_chunk(&raw, 0, lazy_chunk_budget(0))
                        };
                        if scan.end != ChunkEnd::Fault {
                            let mut spans = scan.spans;
                            // Set already only for a stream that is not UTF-8, the one case
                            // whose seam the substitution moves.
                            let recorded_tail = locations.eof_tail;
                            // #5856: a stream with more text than the first chunk covers is
                            // scanned on as the program reads it, and its end is settled when the
                            // scan reaches it; until then it is recorded as one jq has not read to.
                            let more = (scan.end == ChunkEnd::More).then(|| LazyMore {
                                scanned_to: spans.last().map_or(0, |&(_, end)| end),
                                chunks: 1,
                                seams: seams.clone(),
                                last_source: locations.last_src(),
                                last_span: None,
                                recorded_tail,
                                rest: None,
                                model: model_route,
                                sync_before: None,
                            });
                            if recorded_tail.is_none() {
                                // A BOM's lead is no stitch (#7569).
                                debug_assert_eq!(
                                    Seam {
                                        lead: 0,
                                        ..seam.clone()
                                    },
                                    Seam::NONE,
                                    "a lone source is unstitched"
                                );
                                locations.eof_tail = Some(if more.is_some() {
                                    EofTail {
                                        newlines: 0,
                                        unknown: true,
                                    }
                                } else {
                                    EofTail::of_clean_source(raw.as_bytes(), &spans, 0)
                                });
                            }
                            if more.is_none() {
                                spans.shrink_to_fit();
                            }
                            defer_lazy_start(std::rc::Rc::new(raw), spans, src, seam, more);
                            // Moved: the stream is this source's alone, and nothing reads it from
                            // here but the producer, its lines and its fault tail.
                            if let Some(lossy) = lossy_sources.get_mut(pos).and_then(Option::take) {
                                mark_lazy_read_as(lossy);
                            }
                            mark_lazy_stream_end(!unopened_tail);
                            lazy_inputs = true;
                            continue;
                        }
                        // Turned down: the scan this stream's deferral skipped.
                        if locations.eof_tail.is_none() {
                            locations.eof_tail =
                                Some(EofTail::of(&[raw.as_bytes()], false, &seams, false));
                        }
                        // Only when the lazy start is a real part of the stream: it keeps the text
                        // alive for the program to read from, and when the fault is early that
                        // costs the whole text for next to no lazy work (a fault within the first
                        // documents of a 64 MB file held 2% to 9% more memory than the eager
                        // route alone).
                        if scan
                            .spans
                            .last()
                            .is_some_and(|&(_, end)| end >= raw.len() / LAZY_START_MIN_FRACTION)
                        {
                            lazy_prefix = Some(scan.spans);
                        }
                    }
                    // Shared with the lazy prefix, which converts from it as the program reads.
                    let raw = std::rc::Rc::new(raw);
                    let documents_before = values.len();
                    let mut ends = Vec::new();
                    let mut offset = 0;
                    // The ends of the values this source's reads hand out, for the model.
                    let mut model_ends: Vec<usize> = Vec::new();
                    if let Some(spans) = lazy_prefix {
                        if model_route {
                            model_read::push_ends(&mut model_ends, &spans);
                        }
                        offset = spans.last().map_or(0, |&(_, end)| end);
                        defer_lazy_start(std::rc::Rc::clone(&raw), spans, src, seam.clone(), None);
                        // #7948: its documents' lines count jq's reads in the bytes jq read, as
                        // the moved stream's do above (#7934).
                        if let Some(lossy) = lossy {
                            mark_lazy_read_as(lossy.clone());
                        }
                        lazy_inputs = true;
                    }
                    let tail_cx = TailContext {
                        stream: args.stream,
                        file_start,
                        src,
                        seam: &seam,
                        lossy,
                        ends_stream: pos == last && !unopened_tail,
                        lines_before: 0,
                        stop_at_fault: model_route,
                    };
                    let mut first_fault = None;
                    if let Err(error) = read_json_tail(
                        &raw,
                        offset,
                        &tail_cx,
                        &mut values,
                        &mut ends,
                        &mut resumed_errors,
                        &mut first_fault,
                    ) {
                        return Ok(Err(error));
                    }
                    locations.extend_from_ends(
                        src,
                        &raw,
                        seam.clone(),
                        lossy,
                        &ends,
                        values.len() - documents_before,
                    );
                    if model_route {
                        let lazy = model_ends.len();
                        // Moved, not copied, where no lazy prefix comes first: the loop is done
                        // with them.
                        if lazy == 0 {
                            model_ends = ends;
                        } else {
                            model_ends.append(&mut ends);
                        }
                        let file = model_read::EagerFile {
                            text: std::rc::Rc::clone(&raw),
                            base: seam.base,
                            ends: model_ends,
                            lazy,
                            values_before: documents_before,
                            trigger: model_read::EagerFile::trigger_of(first_fault, lossy),
                        };
                        model_triggered |= file.trigger.is_some();
                        model_files.push(file);
                    }
                    continue;
                }
                // Parse as JSON stream: the clean prefix, and the parse error
                // that ended it if the stream turned malformed (#2961).
                let (mut parsed, parse_error) = parse_json_stream_prefix(&raw, origin(&[]));
                // `--slurp` stays all-or-nothing: jq prints nothing for a
                // slurped stream it could not finish parsing. The error goes
                // out in jq's channel at exit 5, like every other malformed
                // document, rather than through `anyhow` at exit 1.
                // #7807: that includes a bare number or literal straight before the stream's last
                // byte, an opener (`1[`), which jq 1.7.1 put in the array before the error (#6004):
                // jq 1.8.2 reads the closing refill before it closes the array, and meets the fault
                // there ([`jq_stream_errors::slurp`]).
                if args.slurp {
                    if let Some(error) = &parse_error {
                        let malformed = MalformedJsonError::new(error.clone());
                        // #5555: the read that met the fault, as the resuming route places it.
                        return Ok(Err(
                            match slurp_fault_at(&raw, seam, parsed.len(), args.stream) {
                                Some(line) => malformed.at_stream_fault(src, line),
                                None => malformed, // patchcov: coverage tolerate-line reason="unreachable: the prefix parse stopped at value `parsed`, which the splitter either delimits or stopped at, so a read is found; kept so a disagreement falls back to line 0 (#5555)"
                            }
                            .into(),
                        ));
                    }
                }
                // Skipped under `--slurp` (#1541) -- see the DSV branch above.
                // The splitter exists here only to feed
                // `locations.extend_from_ends`, so slurp mode skips that scan
                // entirely rather than running it and discarding the result.
                let mut error_line = 0;
                if !args.slurp {
                    // The splitter recognizes every span the parse above
                    // produced a value for (it is the more lenient of the two,
                    // and the prefix parse materializes from its spans), so
                    // it cannot come up short here; unreachable through this
                    // crate's own public CLI surface, and surfaced as an
                    // internal error rather than silently reusing a stale or
                    // wrong offset list if that ever stops holding (#1064).
                    let (spans, split_error) = split_json_values(raw.as_bytes());
                    if spans.len() < parsed.len() {
                        return Ok(Err(anyhow::anyhow!(
                            "internal error: the JSON splitter found {} values where the \
                             stream parse found {}",
                            spans.len(),
                            parsed.len()
                        )));
                    }
                    // The malformed value starts at the first span the parse
                    // did not produce a value for, or where the splitter
                    // itself gave up.
                    let malformed_start = parse_error.is_some().then(|| {
                        spans
                            .get(parsed.len())
                            .map(|&(start, _)| start)
                            .or(split_error)
                            .unwrap_or(raw.len())
                    });
                    // A number or literal the fault's own byte completes is
                    // never read (#5635), as on the resuming route.
                    if let (Some(start), Some(&span)) = (
                        malformed_start,
                        parsed.len().checked_sub(1).and_then(|i| spans.get(i)),
                    ) {
                        if bare_token_lost_to_fault(raw.as_bytes(), span, start, args.stream) {
                            parsed.pop();
                        }
                    }
                    let ends: Vec<usize> = spans
                        .iter()
                        .take(parsed.len())
                        .map(|&(_, end)| end)
                        .collect();
                    locations.extend_from_ends(src, &raw, seam.clone(), lossy, &ends, parsed.len());
                    if let Some(start) = malformed_start {
                        error_line = parse_error_line(raw.as_bytes(), start, seam, args.stream);
                    }
                }
                values.extend(parsed);
                // jq's parser stops at the first malformed value: nothing
                // after it is read, this file or any later one, and the error
                // is raised once the documents before it have been (#2961).
                if let Some(error) = parse_error {
                    trailing_error = Some(TrailingParseError {
                        error,
                        source: u32::try_from(src).unwrap_or(u32::MAX),
                        line: error_line as u64,
                        seq_warning: false,
                        as_parse_error: false,
                    });
                    break;
                }
            }

            // Scoped to `!args.slurp` (#1541): under slurp, `locations` is left
            // empty by design (the branches above skip their pushes), so this
            // invariant no longer holds there and isn't meaningful to check --
            // the real slurp-mode invariant is `InputLocations::single`'s own
            // unconditional single push, asserted independently by `run_jq`'s
            // `debug_assert_eq!(inputs.len(), locations.per_value().len())`.
            if !args.slurp && !lazy_inputs {
                debug_assert_eq!(locations.len(), values.len(), "one location per value");
            }
        }
        // ADR-0033 step 5 (#7987): the loop met a trigger (a fault, or a lone source's first byte
        // that is not UTF-8). Its values before the last sync point ahead of it stand, and jq's
        // reader model reads the rest of the input from there, over the sources as they were read.
        model_read::enter_after_trigger(
            &model_files,
            &model_sources,
            &lossy_sources,
            &bom_cuts,
            model_read::Sink {
                values: &mut values,
                locations: &mut locations,
                errors: &mut resumed_errors,
            },
        );
    }

    // #5661: a lazy candidate's tail is set on whichever route took the stream, as every other
    // stream's is above.
    // #6146: a `--seq` stream's is recorded from its own reader's values (`seq_eof_tail`).
    debug_assert_eq!(
        locations.eof_tail.is_some(),
        records_eof || (track_eof && !args.slurp && seq_stream_shape),
        "the end of stream is recorded where it can be read"
    );

    // Slurp mode: wrap all inputs in an array
    if args.slurp {
        take_unopened_tail(&mut locations);
        let at = match locations.slurp_eof(slurp_eof_line) {
            Some((src, line)) => locations.resolve(src, line),
            None => InputLocation::unknown(),
        };
        // #6589: a read that places its failures among its warnings knows whether one stopped it.
        let array_lost = if seq_slurp_places_failures(args) {
            seq_slurp_stopped
        } else if seq_slurp_defers_failures(args) {
            // #6599: no main loop reads the stream under `-n`, so no failure stops it: a fault the
            // slurp's own call met is queued ahead of the array, and one it did not is queued
            // behind it.
            false
        } else {
            slurped_array_lost(
                args.seq,
                any_open_failure,
                seq_warned || trailing_error.as_ref().is_some_and(|t| t.seq_warning),
            )
        };
        let slurped = if array_lost {
            Vec::new()
        } else {
            vec![OwnedValue::array_from(values)]
        };
        // #6019: the faults a stream held come out of `input` one per call, all of them ahead of
        // the array, the one that ended the stream included. Each names its file by the table
        // `locations` holds, so the array's location is one entry in that table.
        if resume_slurp_done {
            let (src, line) = locations
                .slurp_eof(slurp_eof_line)
                .unwrap_or((0, UNKNOWN_LINE));
            let mut slurped_locations = InputLocations::new(locations.files().to_vec());
            slurped_locations.unopened_tail = locations.unopened_tail;
            // #6480: the faults go ahead of the array, the one at the end of the text included.
            slurped_locations.fault_at_tail = locations.fault_at_tail;
            slurped_locations.push(src as usize, line as usize);
            let mut ahead: Vec<(usize, TrailingParseError)> = resumed_errors
                .into_iter()
                .map(|(_, fault)| (0, fault))
                .collect();
            ahead.extend(trailing_error.take().map(|fault| (0, fault)));
            return Ok(Ok((slurped, slurped_locations, None, ahead)));
        }
        // No array, no location: the queue of a program that reads `input` holds nothing (#6589).
        let slurped_locations = if array_lost {
            InputLocations::new(locations.files().to_vec())
        } else if seq_slurp_defers_failures(args) {
            // #6599: a fault the queue raises names the file it was met in by its index in the
            // whole table, and a read of the array reaches the failures up to its source, so the
            // table stays whole and the array is one entry in it, at the last source
            // (`single_at_end` keeps only the array's own file).
            let (src, line) = locations
                .slurp_eof(slurp_eof_line)
                .unwrap_or((0, UNKNOWN_LINE));
            let mut slurped = InputLocations::new(locations.files().to_vec());
            slurped.unopened_tail = locations.unopened_tail;
            slurped.push(src as usize, line as usize);
            slurped
        } else {
            InputLocations::single_at_end(at, locations.unopened_tail)
        };
        Ok(Ok((
            slurped,
            slurped_locations,
            // A plain-JSON parse error fails `--slurp` outright instead
            // (above); only `--seq`'s deferred warning follows the array
            // (#3201).
            {
                debug_assert!(trailing_error
                    .as_ref()
                    .is_none_or(|t| t.seq_warning || t.line == UNKNOWN_LINE));
                trailing_error
            },
            resumed_errors,
        )))
    } else {
        Ok(Ok((values, locations, trailing_error, resumed_errors)))
    }
}
