//! When an input file that does not open is reported, against the reads of the files around it.

use super::*;

/// The walk [`seq_plain_json_inputs`] hands on (#6620).
pub(super) struct HandedWalk {
    pub(super) walk: Box<crate::cli::jq_seq_reader::SeqStreamWalk>,
    /// Whether it recorded the reader's faults, as the route that queues them asks.
    pub(super) collect_faults: bool,
    /// The length of the bytes it walked.
    pub(super) len: usize,
}

/// What [`seq_plain_json_inputs`] read and walked of a `--seq` stream it found not clean, for the
/// materializing route to take instead of reading and walking it again (#6620).
pub(super) struct SeqPreread {
    /// The files named on the command line; none for stdin.
    pub(super) named: Vec<PathBuf>,
    /// The source's length, which the route that takes the walk checks against the bytes it has.
    pub(super) len: usize,
    /// Where stdin's bytes are in memory (they move to [`STDIN_PUSHBACK`] and back without being
    /// copied), so that the read that takes them is known to hold the bytes the walk saw; 0 for a
    /// named source.
    pub(super) stdin_at: usize,
    /// The files that opened and their bytes, for a named source (stdin's are in
    /// [`STDIN_PUSHBACK`]).
    pub(super) prepared: Option<PreparedInputs>,
    /// The walk ([`model_seq::walk_whole`]'s).
    pub(super) walk: Box<crate::cli::jq_seq_reader::SeqStreamWalk>,
    /// Whether that walk recorded the reader's faults, as the route that queues them asks.
    pub(super) collect_faults: bool,
}

thread_local! {
    /// The walk [`seq_plain_json_inputs`] hands the materializing route (#6620).
    pub(super) static SEQ_PREREAD: RefCell<Option<SeqPreread>> = const { RefCell::new(None) };
    /// Stdin's bytes, read by [`seq_plain_json_inputs`] and handed back when the stream is not
    /// the clean kind it serves (#5674): stdin can be read once, and the materializing route
    /// reads it through [`read_stdin_bytes`].
    pub(super) static STDIN_PUSHBACK: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    /// The named source [`seq_plain_json_inputs`] read and found not clean, when it has no walk to
    /// hand on (#7200): the files named and what it read of them, for the read that would otherwise
    /// open them again.
    pub(super) static NAMED_PUSHBACK: RefCell<Option<(Vec<PathBuf>, PreparedInputs)>> = const { RefCell::new(None) };
    /// The read of stdin that failed before the probe of a pipe saw 4 MiB (#7024): the route that reads
    /// stdin whole reports it, as it would have had it made the read itself.
    pub(super) static STDIN_PUSHBACK_ERROR: RefCell<Option<std::io::Error>> = const { RefCell::new(None) };
    /// A source the stream reader was reading failed part-way (#5498): jq reports it and exits 2.
    pub(super) static INPUT_READ_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the first input that would not open was among the ones that did, as the queue's
    /// source tags count them (#6006): jq's main loop reads no further input once its reader has
    /// moved past it.
    pub(super) static FIRST_OPEN_FAILURE_AT: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    /// The input files that would not open, which `input`/`inputs` have not reached yet (#6475):
    /// each with the number of files that opened before it, in order. jq opens a file when its
    /// reader has read the one before and asks for more, so a failure is said then, and not at
    /// all by a program that stops reading earlier.
    pub(super) static PENDING_OPEN_FAILURES: RefCell<std::collections::VecDeque<(usize, InputFileOpenError)>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
    /// Whether the read hook is installed for failures found as the run goes (#7024): `-R` and
    /// `input`/`inputs` (#7197) over a long list of files open each when they reach it, so none is
    /// pending when the queue is seeded.
    pub(super) static RAW_OPEN_FAILURES_POSSIBLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a pending failure was reported by a read, which makes the run exit 2 (#6475).
    pub(super) static LAZY_OPEN_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the pending failure is a directory last in a slurp that reads `input` (#6604): the
    /// read that finds the stream at its end says it, where every other route leaves it out. The
    /// `--seq -s -n` routes do not set it (#6676): their array read reaches the directory like any
    /// other read ([`reach_last_directory`]), and a stream warned of at its end has no such read.
    pub(super) static SLURP_DIRECTORY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a read has reached the directory that is the last file, outside a slurp (#6615):
    /// jq's reader then counts the failure, and says it on the program's next read.
    pub(super) static LAST_DIRECTORY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a read has been made since a slurp's last directory was left to the reads (#6789):
    /// the slurp's own read went through the directory, and the program's next read says it.
    pub(super) static SLURP_READ_SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the failure being reported is reported by such a read, and not by the run's own
    /// flush of what its reads did not reach.
    pub(super) static REPORTED_BY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the read in progress is the main loop's own (#6604), and not the program's.
    pub(super) static MAIN_LOOP_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the program itself reads `input`, `inputs` or `input_line_number` (#6522), which
    /// [`read_inputs`]' `track_eof` cannot say for `--seq`: its main loop reads through the queue
    /// whatever the program is.
    pub(super) static PROGRAM_READS_INPUTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the program calls `input` or `inputs` (#6774): the part of
    /// [`PROGRAM_READS_INPUTS`] that reads the text after the read it is in. `input_line_number`
    /// asks where the read stands and reads nothing, so a warning it cannot reach is not said.
    pub(super) static PROGRAM_PULLS_INPUTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the program calls `halt` or `halt_error` (#7775), so its main loop can stop before the
    /// last input: [`windowed_seq_file`] then reads no file whole before the first record runs.
    pub(super) static PROGRAM_HALTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the plain JSON stream [`get_inputs`] read opens with part of the byte-order mark and
    /// departs from it (#7863): jq's parser stays in that fault, so every read of `input` after
    /// the first meets `Malformed BOM` again, and [`seed_input_queue`] arms the queue to do so.
    pub(super) static BROKEN_MARK_STREAM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The name of the last file named, when it did not open (#6480), for [`get_inputs`] to give a
    /// source of its own.
    pub(super) static UNOPENED_TAIL_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Whether the last value of the text completes only at its end (#6480), for
    /// [`take_unopened_tail`] to hand to the locations with the name above.
    pub(super) static LAST_VALUE_AT_TAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the text's first fault is at its end (#6480), for [`take_unopened_tail`].
    pub(super) static FAULT_AT_TAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the first fault of the text is at its end (#6480): the read of that fault sent
    /// jq's reader past the last file, so it reaches every pending failure.
    pub(super) static FAULT_ENDS_TEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// For each fault the `--seq` reader holds, in the order its reads deliver them, whether the
    /// fault is at the end of the text (#6643): a stream that faults in the middle and at its end
    /// has one of each, and only the read of the last reaches a directory given last. Empty where
    /// [`FAULT_ENDS_TEXT`] decides alone. A `-n` slurp's text with several faults fills it too
    /// (#6625), in `seed_input_queue` after `defer_open_failures` has cleared it.
    pub(super) static SEQ_FAULT_ENDS: RefCell<std::collections::VecDeque<bool>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
}

/// Leaves `failures` for the reads of the `input` queue to report as they reach them (#6475).
/// `fault_ends_text` says the text the files make first faults at its end, which a read reaches
/// only by asking past the last file (#6480).
pub(super) fn defer_open_failures(
    failures: Vec<(usize, InputFileOpenError)>,
    fault_ends_text: bool,
) {
    PENDING_OPEN_FAILURES.with(|pending| *pending.borrow_mut() = failures.into());
    FAULT_ENDS_TEXT.with(|ends| ends.set(fault_ends_text));
    SEQ_FAULT_ENDS.with(|ends| ends.borrow_mut().clear());
}

/// Whether `--seq`'s own reader over the text the files `raws` make faults, and only before the end
/// of the text (#6610): a fault in the middle of the stream stops a program that reads it before a
/// read past the last file is made. The reader's report of what it holds open at the end
/// (`... at EOF`) is raised by that read instead, which reaches a directory last, and a stream
/// holding both is not told apart by the hook, which treats every fault read alike.
pub(super) fn seq_faults_all_before_end(raws: &[Vec<u8>], unopened_tail: bool) -> bool {
    let sources: Vec<(Option<usize>, Vec<u8>)> = raws
        .iter()
        .enumerate()
        .map(|(at, raw)| (Some(at), raw.clone()))
        .collect();
    let walk = crate::cli::jq_seq_reader::walk_stream_collecting(
        &sources,
        false,
        true,
        crate::cli::jq_seq_reader::Tail::of(unopened_tail),
        &mut |_| {},
    );
    !walk.faults.is_empty()
        && walk
            .faults
            .iter()
            .all(|fault| !fault_is_at_eof(&fault.body))
}

/// For each fault `--seq`'s own reader holds over the text the files `raws` make, in order, whether
/// it is at the end of the text (#6643), for [`SEQ_FAULT_ENDS`]. Empty for a stream without a fault.
pub(super) fn seq_fault_ends(raws: &[Vec<u8>], unopened_tail: bool) -> Vec<bool> {
    let sources: Vec<(Option<usize>, Vec<u8>)> = raws
        .iter()
        .enumerate()
        .map(|(at, raw)| (Some(at), raw.clone()))
        .collect();
    crate::cli::jq_seq_reader::walk_stream_collecting(
        &sources,
        false,
        true,
        crate::cli::jq_seq_reader::Tail::of(unopened_tail),
        &mut |_| {},
    )
    .faults
    .iter()
    .map(|fault| fault_is_at_eof(&fault.body))
    .collect()
}

/// Whether `--seq`'s own reader reads the text the files `raws` make without a fault (#6555): no
/// diagnostic, so each value is read
/// where a JSON stream's is and nothing else comes out of the input queue. That holds for
/// `--stream` and `--stream-errors` too, whose events of a clean record stream are placed as their
/// values'. A slurp reads every file before the program runs, so this is asked only of a run
/// without `-s`. Since #6584 it decides only a run whose last failure is not a source of its own
/// (a directory), the rest being placed by `seq_readers_place_reads`.
pub(super) fn seq_text_reads_clean(raws: &[Vec<u8>], unopened_tail: bool) -> bool {
    let sources: Vec<(Option<usize>, Vec<u8>)> = raws
        .iter()
        .enumerate()
        .map(|(at, raw)| (Some(at), raw.clone()))
        .collect();
    let mut warned = false;
    // Collecting the faults, as the queue's own walk does.
    let walk = crate::cli::jq_seq_reader::walk_stream_collecting(
        &sources,
        false,
        true,
        crate::cli::jq_seq_reader::Tail::of(unopened_tail),
        &mut |_| {
            warned = true;
        },
    );
    !warned && walk.faults.is_empty()
}

/// The open failures jq's reader reaches before its parser stops (#6485): it opens the files in
/// order, so one is reported when the reader has read the file before it, and a fault in the text
/// stops the main loop, which opens no file after it. A failure sits after the `at` files that
/// opened before it. A fault at the end of the text is met after the last file (#6476), and a run
/// with no fault reads them all. Only a JSON text has such a fault: `-R`, `--seq`, DSV and
/// `--stream-errors` read on past one.
pub(super) fn open_failures_reached<'a>(
    failures: &'a [(usize, InputFileOpenError)],
    raws: &[Vec<u8>],
    args: &JqCommand,
    main_loop_only: bool,
) -> &'a [(usize, InputFileOpenError)] {
    if failures.is_empty()
        // `--validate` is its own, stricter check of the files, which reports in its own order.
        || args.validate
    {
        return failures;
    }
    if args.raw_input || args.seq || args.input_dsv.is_some() || args.stream_errors {
        // #6522: these read on past a fault, but jq's main loop still ends the run one value past
        // the first open failure: a failure after the file that value comes from is never
        // reached, when the file holds the whole value.
        if main_loop_only {
            // #6646: a `--seq --stream` text whose last file before the failure ends in a
            // container with a scalar before its closer holds that closer's event back until
            // the next read, which is the open of the failed file: the main loop ends there, so
            // the failures after the first are not reached.
            if held_back_closer_before(args, raws, &failures[0]) {
                return &failures[..1];
            }
            // #6732: the stream parser's own first yield past the first failure says which file the
            // value the main loop reads comes from, and what its reader has asked of the failures
            // by then.
            if plain_stream_errors(args) {
                match first_yield_past_failure(raws, failures[0].0) {
                    Some(YieldPast::EndOfText) => return failures,
                    Some(YieldPast::File(file)) => {
                        let reached = failures.iter().take_while(|&&(at, _)| at <= file).count();
                        return &failures[..reached];
                    }
                    None => {}
                }
            }
            // The first file with bytes from the first failure on holds the value, or the end of
            // one that started before it. A line with no newline goes on into the next file with
            // bytes; the other readers stop where they cannot tell.
            let mut files = raws
                .iter()
                .enumerate()
                .skip(failures[0].0)
                .filter(|(_, raw)| !raw.is_empty());
            let file = if args.raw_input || args.input_dsv.is_some() {
                files
                    .find(|(_, raw)| first_value_completes_in(raw, args))
                    .map(|(at, _)| at)
            } else {
                files
                    .next()
                    .filter(|(at, _)| first_value_completes_at(raws, *at, args))
                    .map(|(at, _)| at)
                    // #6732: a first event that a file hands on to the next (`1` then `1\n`) is
                    // read where the files together complete it.
                    .or_else(|| {
                        plain_stream_errors(args)
                            .then(|| first_event_completing_file(raws))
                            .flatten()
                            .filter(|&file| file >= failures[0].0)
                    })
            };
            if let Some(file) = file {
                let reached = failures.iter().take_while(|&&(at, _)| at <= file).count();
                return &failures[..reached];
            }
        }
        return failures;
    }
    match first_stream_fault(raws) {
        Some((file, false)) => {
            let reached = failures.iter().take_while(|&&(at, _)| at <= file).count();
            &failures[..reached]
        }
        _ => failures,
    }
}

/// Whether `args` read JSON text with `--stream-errors` and no `--seq`: jq's streaming parser reads
/// the files as one stream, so a file that did not open is an empty read in it and a closing event
/// the file before it held back is read there (#6646).
pub(super) fn plain_stream_errors(args: &JqCommand) -> bool {
    args.stream_errors && !args.seq && !args.raw_input && args.input_dsv.is_none()
}

/// Whether `args` slurp JSON text through jq's streaming parser without `--seq` (`-s --stream`,
/// `-s --stream-errors`, #6730): the files are one stream there too, so a file that did not open is
/// an empty read of it.
pub(super) fn slurp_by_stream_parser(args: &JqCommand) -> bool {
    args.slurp
        && !args.seq
        && !args.raw_input
        && args.input_dsv.is_none()
        && (args.stream || args.stream_errors)
}

/// Whether the source read just before `failure` ends in a closing event the stream parser holds
/// back until the next read (#6646), which is the read of the failed file: the main loop ends
/// there. A file between the two, even an empty one, takes that read, and the failure is then met
/// by a later one. `--seq --stream` and `--stream-errors` read with the streaming parser, as does
/// plain `--stream-errors`.
pub(super) fn held_back_closer_before(
    args: &JqCommand,
    raws: &[Vec<u8>],
    failure: &(usize, InputFileOpenError),
) -> bool {
    let streams = (args.seq && (args.stream || args.stream_errors)) || plain_stream_errors(args);
    // A directory is a source of its own, which the failure is placed after (#6472); a file that
    // did not open is placed at the source it would have been, which is an empty one on the routes
    // that give it one (#6646), and at the end of the sources for the last file named.
    let (at, ref error) = *failure;
    let own = if error.is_directory() { at - 1 } else { at };
    streams
        && own.checked_sub(1).is_some_and(|before| {
            raws.get(before).is_some_and(|raw| {
                // A fault met before the end (`1` after a value with no separator) is raised
                // where it is, and the closer after it is not the read the directory takes.
                // #6732: that holds for a closer that is a whole value of its own file too
                // (`[1,2` then `{"a":1}` faults at the `{`).
                let faults_before_end = plain_stream_errors(args)
                    && matches!(first_stream_fault(&raws[..=before]), Some((_, false)));
                !faults_before_end
                    && (closing_event_lags(raw, args.seq)
                        // #6732: the files are one byte stream, so the closer may belong to a
                        // container an earlier file left open, which the file alone is not a value
                        // of. A file between, even an empty one, takes the read, so the closer is
                        // its own.
                        || (plain_stream_errors(args)
                            && !raw.is_empty()
                            && !last_read_fills_buffer(raw)
                            && closer_lags_in_joined_text(&raws[..=before])))
            })
        })
}

/// Where the first thing `--stream-errors` yields past the first open failure comes from (#6732).
enum YieldPast {
    /// The parse error that ends the text, or a value completed only by asking past the last file:
    /// the reader has opened, and counted, every file that did not open by then.
    EndOfText,
    /// A value or a fault read while the parser was in this file.
    File(usize),
}

/// The first thing the stream parser yields once its reader is past the first open failure (one
/// that opened after `first_failure` files). A number or a literal the files end in completes only
/// when the reader asks for more, so the yield may come from a file past a second failure (`[` then
/// `1 2` then `[`: the fault is raised in the third file) or from the end of the text (`[` then
/// `1 2`), and jq has by then opened, and counted, every file that did not open before it. `None`
/// for a text longer than [`crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT`], which is not read
/// for it, and for a stream that yields nothing past the failure.
fn first_yield_past_failure(raws: &[Vec<u8>], first_failure: usize) -> Option<YieldPast> {
    if raws.iter().map(Vec::len).sum::<usize>()
        > crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT
    {
        return None;
    }
    let sources: Vec<(Option<usize>, Vec<u8>)> = past_stream_bom(raws)
        .into_iter()
        .enumerate()
        .map(|(at, text)| (Some(at), text.to_vec()))
        .collect();
    let mut reader = crate::cli::jq_stream_errors::Reader::new(&sources[..]);
    while let Some(yielded) = reader.next_yielded() {
        if yielded.location.0 >= first_failure {
            // Only a fault is placed here: a value is placed by the rules below.
            let fault = yielded.error.as_deref()?;
            // One at the end of the text is raised by the read that asks past the last file.
            return Some(if fault_is_at_eof(fault) {
                YieldPast::EndOfText
            } else {
                YieldPast::File(yielded.location.0)
            });
        }
    }
    None
}

/// Whether the text the files `raws` make, read as one stream, ends in a closing event the stream
/// parser holds back (#6732): its last byte closes a container, and the byte before it is a
/// scalar's. [`closing_event_lags`] asks the same of one file that is a whole value; here the closer
/// may close a container an earlier file opened (`[` then `{"a":1}`, `[[` then `1]`), so the whole
/// stream is scanned, and a text whose brackets do not match, which faults, does not lag.
pub(super) fn closer_lags_in_joined_text(raws: &[Vec<u8>]) -> bool {
    let total: usize = raws.iter().map(Vec::len).sum();
    let (mut open, mut in_string, mut escaped) = (Vec::new(), false, false);
    let mut previous = 0u8;
    for (at, &byte) in raws.iter().flatten().enumerate() {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            previous = byte;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' => open.push(b']'),
            b'{' => open.push(b'}'),
            b']' | b'}' => {
                if open.pop() != Some(byte) {
                    return false;
                }
                if at + 1 == total {
                    return !matches!(previous, b'[' | b'{' | b']' | b'}' | b',' | b':');
                }
            }
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            _ => {}
        }
        previous = byte;
    }
    false
}

/// Whether the last read of the file `raw` fills jq's `fgets` buffer, so that a read of the same
/// file that returns nothing follows it (#6760). One definition for [`closing_event_lags`] and the
/// joined-text test of [`held_back_closer_before`] (#6732), which must agree on it.
fn last_read_fills_buffer(raw: &[u8]) -> bool {
    crate::cli::jq_seq_reader::fgets_reads(raw)
        .last()
        .is_some_and(|read| read.fills(JQ_READER.read_len))
}

/// Whether the last record of the `--seq` text `raw` leaves jq's stream parser holding its closing
/// event until the next read (#6646): a top-level container that ends at the last byte of the text,
/// whose closer follows a scalar. `[1]`, `{"a":"b"}`, `[[],1]` and `[1,2]` do; `[]`, `[[1]]`,
/// `{"a":{}}` and a text with a byte after the closer (`[1]\n`) do not, as the closer then reads
/// with the scalar's own token. Captured from jq 1.7.1.
///
/// `seq` is a `--seq` stream, whose last record is what follows its last record separator; plain
/// JSON's last value is the text's end (#6646).
pub(super) fn closing_event_lags(raw: &[u8], seq: bool) -> bool {
    // A last read that fills jq's buffer is followed by a read of the same file that returns
    // nothing, and the closer comes out of that one, in the file itself (#6760).
    if last_read_fills_buffer(raw) {
        return false;
    }
    let record = if seq {
        raw.rsplit(|&b| b == 0x1e).next().unwrap_or(raw)
    } else {
        raw
    };
    let start = record
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .unwrap_or(record.len());
    let record = &record[start..];
    let [b'[' | b'{', .., b']' | b'}'] = record else {
        return false;
    };
    // A text that is not one well-formed value (`[1}`, `{"a"}`) faults, and jq reports differently.
    if serde_json::from_slice::<serde::de::IgnoredAny>(record).is_err() {
        return false;
    }
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    let mut previous = 0u8;
    for (at, &byte) in record.iter().enumerate() {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            previous = byte;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth = match depth.checked_sub(1) {
                    Some(depth) => depth,
                    None => return false,
                };
                if depth == 0 {
                    // The top-level closer is the last byte, and a scalar's last byte is before it.
                    return at + 1 == record.len()
                        && !matches!(previous, b'[' | b'{' | b']' | b'}' | b',' | b':');
                }
            }
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            _ => {}
        }
        previous = byte;
    }
    false
}

/// Whether the first value a reader takes from `raw` (a line for `-R`, a record for `--seq` or
/// `--input-dsv`, an event for `--stream-errors`) is complete inside it, so that reading it asks for
/// no more of the files after it (#6522, #6585). `false` where it cannot tell.
pub(super) fn first_value_completes_in(raw: &[u8], args: &JqCommand) -> bool {
    if let Some(delimiter) = args.input_dsv {
        // A record still open at the end of a file is joined to the next file's (#6601) and read
        // from the file it ends in, so the first row after a missing file is read from the first
        // file past it that has bytes, whichever file closes it (#6585). A file that is still
        // open at its end and has no earlier record in it is the last that opened (the join has
        // emptied any other), and its one row asks for the next file (#6669), as `-R`'s line with
        // no newline does.
        open_dsv_record_start(raw, dsv_config(delimiter).quote_char) != Some(0)
    } else if args.raw_input {
        raw.contains(&b'\n')
    } else {
        // A record ends at the next record separator.
        raw.iter().filter(|&&b| b == 0x1e).count() >= 2
    }
}

/// [`first_value_completes_in`] for the file at `at` of `raws`, and for `--stream-errors`, whose
/// first event is complete inside the file when the next file's bytes cannot change it (#6591),
/// whatever follows it in the file: `[1,` is complete, `[1` is not.
///
/// That holds only when the files before it leave the parser between tokens
/// ([`text_ends_between_tokens`]). One that ends inside a string, a number or a literal hands its
/// token on, so the first event is made of its end and this file's start, and this file alone
/// cannot say whether it is complete: it is judged as a clean whole, as it was before.
pub(super) fn first_value_completes_at(raws: &[Vec<u8>], at: usize, args: &JqCommand) -> bool {
    if args.stream_errors && !args.seq {
        let raw = &raws[at][..];
        if !text_ends_between_tokens(&raws[..at]) {
            // #6732: a number or a literal the files before end in goes on into this one, and the
            // first event is complete where this file has a byte that does not continue it, so a
            // file of several values (`1 2`) completes it whatever its own last token is. One that
            // ends inside a string is judged as a clean whole.
            let completes = if text_ends_in_string(&raws[..at]) {
                source_ends_cleanly(raw, args)
            } else {
                raw.iter().any(|&byte| {
                    !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
                })
            };
            return completes && first_stream_fault(&raws[at..=at]).is_none();
        }
        // jq skips a byte-order mark at the front of its input, which the first files with bytes
        // may share (#7566).
        let cuts = crate::cli::front_matter::stream_bom_cuts(raws.iter().map(Vec::as_slice));
        let bom = crate::cli::front_matter::bom_cut_at(&cuts, at);
        crate::cli::jq_stream_errors::first_event_completes_in(&raw[bom..])
    } else {
        first_value_completes_in(&raws[at], args)
    }
}

/// The file the first event of the `--stream-errors` text the files `raws` make is complete in
/// (#6732), whatever follows it: a bare number (`1`, then `1\n`) or a container's scalar (`[1`,
/// then `,2]`) that a file hands on is finished by the next one, which a judgment of one file at a
/// time ([`first_value_completes_at`]) cannot see. `None` where no file ends it or it is too long
/// to read for.
pub(super) fn first_event_completing_file(raws: &[Vec<u8>]) -> Option<usize> {
    let limit = crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT;
    let mut text: Vec<u8> = Vec::new();
    // jq skips a byte-order mark at the front of its input, which the first files with bytes may
    // share (#7566).
    let texts = past_stream_bom(raws);
    let files = raws.iter().enumerate().filter(|(_, raw)| !raw.is_empty());
    for (at, _) in files {
        // Never more than the prefix a first event is read in: a longer one is not worth the copy.
        let room = limit - text.len();
        let bytes = texts[at];
        text.extend_from_slice(&bytes[..bytes.len().min(room)]);
        if crate::cli::jq_stream_errors::first_event_completes_in(&text) {
            return Some(at);
        }
        if text.len() >= limit {
            return None;
        }
    }
    None
}

/// Whether the text the files `raws` make ends between JSON tokens (#6591): outside a string, and
/// not on a byte a number or a literal goes on with. The next file then starts a token of its own.
fn text_ends_between_tokens(raws: &[Vec<u8>]) -> bool {
    let last = raws.iter().rev().find_map(|raw| raw.last());
    !text_ends_in_string(raws)
        && last.is_none_or(|&byte| {
            !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        })
}

/// Whether the text the files `raws` make ends inside a string (#6732): one pass over the bytes,
/// tracking only quotes and backslashes.
fn text_ends_in_string(raws: &[Vec<u8>]) -> bool {
    let (mut in_string, mut escaped) = (false, false);
    for &byte in raws.iter().flatten() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        }
    }
    in_string
}

/// The file jq's parser is reading when it meets the first fault of the text the files `raws`
/// make, and whether that fault is at the end of the text, or `None` when it reads every value
/// ([`jq::jq_stream_fault_chunk`]). jq skips the byte-order mark at the front of its input, which the
/// first files with bytes may share (#7566).
pub(super) fn first_stream_fault(raws: &[Vec<u8>]) -> Option<(usize, bool)> {
    jq::jq_stream_fault_chunk(past_stream_bom(raws))
}

/// Reports the pending open failures a read has reached (#6475): the ones before the source it
/// read, or every one when it found the stream at its end (`None`). A read of a `fault` at the end
/// of the text found the end too (#6480): `[1,` waits for more, so jq's reader asks the next file
/// before it raises `Unfinished JSON term at EOF`.
pub(super) fn report_reached_open_failures(read: Option<u32>, fault: bool) {
    // #6643: a `--seq` stream names, per fault, whether it is at the end; the rest of the routes hold
    // one fault at most, which the flag of the whole read names.
    let ends_text = fault
        && SEQ_FAULT_ENDS
            .with(|ends| ends.borrow_mut().pop_front())
            .unwrap_or_else(|| FAULT_ENDS_TEXT.with(std::cell::Cell::get));
    let read = read.filter(|_| !ends_text);
    // #6789: a slurp's own read is the first one made; the failures it reaches before the directory
    // given last do not change that, so the flag is taken here and not where the directory is met.
    let after_slurp_read = SLURP_READ_SEEN.with(|seen| seen.replace(true));
    // #6725: a read that comes from a directory in the middle of the list (the closer the file
    // before it held back, read where its own read failed) has counted the failure already,
    // which makes the run exit 2 whatever else it does; what jq says of it comes on a read after.
    PENDING_OPEN_FAILURES.with(|pending| {
        if let (Some(&(at, ref failure)), Some(source)) = (pending.borrow().front(), read) {
            if failure.kind == (InputFileErrorKind::Directory { last: false })
                && at.checked_sub(1) == Some(source as usize)
            {
                LAZY_OPEN_FAILED.with(|seen| seen.set(true));
            }
        }
    });
    loop {
        // The failure the read reached, and whether it is a directory given last that this read
        // says (#6615), which `report_unopenable_input` would leave out.
        let next = PENDING_OPEN_FAILURES.with(|pending| {
            let mut pending = pending.borrow_mut();
            let last_directory = pending
                .front()
                .is_some_and(|(_, failure)| is_last_directory_outside_slurp(failure));
            let reached = match pending.front() {
                Some(&(at, _)) if last_directory => reach_last_directory(at, read),
                Some((at, failure))
                    if failure.is_last_directory()
                        && SLURP_DIRECTORY_READ.with(std::cell::Cell::get) =>
                {
                    slurp_directory_reached(*at, read, after_slurp_read)
                }
                Some(&(at, _)) => read.is_none_or(|source| at <= source as usize),
                None => false,
            };
            reached
                .then(|| pending.pop_front())
                .flatten()
                .map(|(_, failure)| (failure, last_directory))
        });
        let Some((failure, last_directory)) = next else {
            return;
        };
        if last_directory {
            failure.report();
            return;
        }
        let mut failed = false;
        report_unopenable_input(&failure, &mut failed);
        LAZY_OPEN_FAILED.with(|seen| seen.set(seen.get() || failed));
    }
}

/// Whether `failure` is a directory given last, in a run that is not a slurp (#6615), whose
/// reads [`reach_last_directory`] follows. A slurp's is [`SLURP_DIRECTORY_READ`]'s (#6604).
fn is_last_directory_outside_slurp(failure: &InputFileOpenError) -> bool {
    failure.is_last_directory() && !SLURP_DIRECTORY_READ.with(std::cell::Cell::get)
}

/// What a read does to the directory given last, pending after the `at` files before it (#6615),
/// and whether it says `Is a directory` now. jq's reader counts the failure when its read of the
/// directory fails, which makes the run exit 2, and prints the message the next time it is asked
/// for more. A read reaches the directory when its value comes from it (a last value that
/// completes only at the end of the text, read on into the directory) or when it finds the stream
/// at its end (`read` is `None`). Only the program asks again after that: jq's main loop reads no
/// more once a read has failed. The message comes with the first read after the one that reached
/// it, whatever that read returns: past the end it is `break`, and for a slurp whose text faulted
/// it is the array the faults were ahead of (#6625).
fn reach_last_directory(at: usize, read: Option<u32>) -> bool {
    // Once a read has reached it, every read after is the one that is asked again, whatever the
    // source it carries (a slurp's array sits at its first file, #6676).
    let read_before = LAST_DIRECTORY_READ.with(std::cell::Cell::get);
    if !read_before && read.is_some_and(|source| (source as usize) + 1 < at) {
        return false;
    }
    LAZY_OPEN_FAILED.with(|seen| seen.set(true));
    LAST_DIRECTORY_READ.with(|seen| seen.set(true));
    read_before && REPORTED_BY_READ.with(std::cell::Cell::get)
}

/// Whether a read reaches the directory a slurp's last file is (#6604, #6789): the read that finds
/// the stream at its end, a read from a source past it, and the program's read after the slurp's
/// own, which went through the directory when it read every file: jq's reader says the failure on
/// the next read it is asked for, whatever that read returns (the fault event a `--seq -s
/// --stream-errors` stream ends in is such a read). The main loop's own read never says it.
fn slurp_directory_reached(at: usize, read: Option<u32>, after_slurp_read: bool) -> bool {
    (after_slurp_read && REPORTED_BY_READ.with(std::cell::Cell::get))
        || read.is_none_or(|source| at <= source as usize)
}

/// Whether the directory given last, behind other failures that the run reports up front, is left
/// to the reads that [`reach_last_directory`] follows (#6625): a run whose program reads `input`
/// (or `-n`), over JSON or `-R` text that is not slurped, with every failure reached.
pub(super) fn last_directory_left_to_reads(
    args: &JqCommand,
    track_eof: bool,
    failures: &[(usize, InputFileOpenError)],
    reached: usize,
) -> bool {
    (args.null_input || track_eof)
        && !args.slurp
        && (reads_place_json_or_text_failures(args) || stream_errors_reads_place_failures(args))
        && failures.len() > 1
        && reached == failures.len()
        && ends_in_last_directory(failures)
}

/// Whether a `--stream-errors` run whose main loop alone reads (#6522) leaves the failures it
/// reached to that loop's reads, as `-R` does (#6683): a file is reported, and a directory counted,
/// only when a read gets there, so a program that halts first reports nothing.
///
/// Only where the first value the loop reads completes inside its own file, before the first
/// failure: one that needs the next file to end (a bare number with no newline) sends the reader
/// into the failure on that first read, which then counts it whatever the program does next. A file
/// with bytes behind the failure does not matter then (#6683): the loop reads its next value from
/// there, and a program that halts first never gets so far, so jq reports nothing and exits with the
/// halt's status.
pub(super) fn stream_errors_main_loop_places_failures(
    args: &JqCommand,
    reached: &[(usize, InputFileOpenError)],
    raws: &[Vec<u8>],
) -> bool {
    let Some(&(first_failure, _)) = reached.first() else {
        return false;
    };
    if !stream_errors_reads_place_failures(args) {
        return false;
    }
    // #6732: a first event that a file hands on to the next (`1` then `1\n`) completes in the
    // file that ends it, so the failure behind that file is not the first read's.
    raws.iter()
        .position(|raw| !raw.is_empty())
        .is_some_and(|file| file < first_failure && first_value_completes_at(raws, file, args))
        || first_event_completing_file(raws).is_some_and(|file| file < first_failure)
}

/// Whether `args` read JSON text with `--stream-errors` alone: its in-memory route (without `-n`, or
/// with a program that reads `input`) is placed by the reads as a JSON text is (#6661), where
/// `--seq`, DSV and `--validate` place their own. Not [`reads_place_json_or_text_failures`], which
/// also gates [`fault_leaves_failures_to_reads`]: a `--stream-errors` fault is an event the
/// reader goes on past, not one that stops the program ahead of the directory.
fn stream_errors_reads_place_failures(args: &JqCommand) -> bool {
    args.stream_errors && !(args.seq || args.input_dsv.is_some() || args.validate)
}

/// Whether a `-n` run's text faults before some of its open failures, which the fault left out of
/// the failures its reads reached (#6625, #6656): the reads that follow the fault place them, and
/// a directory given last by [`reach_last_directory`].
pub(super) fn fault_leaves_failures_to_reads(
    args: &JqCommand,
    failures: &[(usize, InputFileOpenError)],
    reached: usize,
    text_faults: bool,
) -> bool {
    args.null_input
        && !args.raw_input
        && (reads_place_json_or_text_failures(args) || slurp_stream_reads_place_failures(args))
        // A slurp's text that faults hands its reads the fault and then the array (#6671).
        && !failures.is_empty()
        && (reached < failures.len() || (args.slurp && text_faults))
}

/// Whether `-n -s --stream` reads a JSON text in memory (#6730): the stream reader's faults are
/// events the program's `input` meets one by one and goes on past, and then the array, so the
/// failures after a fault are the reads' to place as the plain `-n -s` text's are. `--seq`,
/// `--stream-errors`, `-R`, DSV and `--validate` place their own.
fn slurp_stream_reads_place_failures(args: &JqCommand) -> bool {
    args.slurp
        && args.stream
        && !(args.stream_errors
            || args.seq
            || args.raw_input
            || args.input_dsv.is_some()
            || args.validate)
}

/// Whether the input is JSON text or `-R` lines, the readers whose reads [`reach_last_directory`]
/// follows (#6625), and not `--seq`, `--stream`, `--stream-errors`, DSV or `--validate`, which
/// place their own (#6624).
fn reads_place_json_or_text_failures(args: &JqCommand) -> bool {
    !(args.seq || args.stream || args.stream_errors || args.input_dsv.is_some() || args.validate)
}

/// Leaves a slurp's last directory to the extra input a program that reads `input` asks for after
/// the array (#6604), which says `Is a directory` where the main loop's own read would not.
pub(super) fn leave_last_directory_to_slurp_read(directory: Vec<(usize, InputFileOpenError)>) {
    defer_open_failures(directory, false);
    SLURP_DIRECTORY_READ.with(|slurp| slurp.set(true));
}

/// Whether the last of `failures` is a directory given last.
pub(super) fn ends_in_last_directory(failures: &[(usize, InputFileOpenError)]) -> bool {
    failures
        .last()
        .is_some_and(|(_, failure)| failure.is_last_directory())
}

/// Whether a source's last byte ends what jq's parser reads there, so that a read of its last value
/// does not go on to the next file for more (#6475). Only a bare number or literal at the end of the
/// file completes at its end, so what ends in a letter, a digit or `+`, `-` or `.` does not; with
/// `-R` a line is complete at its newline alone.
pub(super) fn source_ends_cleanly(bytes: &[u8], args: &JqCommand) -> bool {
    if args.input_dsv.is_some() {
        // A record left open at the end of a file is joined to the next file's (#6601), so the row
        // carries the file it ends in and the hook reports a failure between them when it is read,
        // as `-R`'s line is (#6585): no file sends the reader on past one that did not open.
        return true;
    }
    match bytes.last() {
        None => true,
        Some(&last) if args.raw_input => last == b'\n',
        Some(&last) => !(last.is_ascii_alphanumeric() || matches!(last, b'+' | b'-' | b'.')),
    }
}

/// Has the `input` queue report the failures [`defer_open_failures`] left, as its reads reach them
/// (#6475). After the seed, which clears the hook.
pub(super) fn install_open_failure_hook() {
    if PENDING_OPEN_FAILURES.with(|pending| !pending.borrow().is_empty())
        || RAW_OPEN_FAILURES_POSSIBLE.with(std::cell::Cell::get)
    {
        jq::set_input_read_hook(|read, fault| {
            REPORTED_BY_READ
                .with(|by_read| by_read.set(!MAIN_LOOP_READ.with(std::cell::Cell::get)));
            report_reached_open_failures(read, fault);
            REPORTED_BY_READ.with(|by_read| by_read.set(false));
        });
    }
}

/// Note that the input at `at` (among the ones that opened) is past a file that did not open,
/// unless an earlier one already was (#6006).
pub(super) fn note_open_failure_at(at: usize) {
    FIRST_OPEN_FAILURE_AT.with(|first| {
        if first.get().is_none() {
            first.set(Some(at));
        }
    });
}

/// Whether jq's main loop would read another input: not once its reader has read from a file past
/// one that did not open (`while (jq_util_input_errors(...) == 0 && ...)` in jq's `main`). The
/// input that took it there is still processed: `missing a.json` under `--stream` prints the first
/// event of `a.json` and stops (#6006).
///
/// Two signs say the reader got there, and either ends the loop: the location of the value read
/// last names a source past the failure, or a read has reported the failure
/// ([`LAZY_OPEN_FAILED`], #6781). The second covers the closing event a file held back, which is
/// read at the end of the text and names no later source: a program's own `input` that reads it
/// leaves the first sign false.
pub(super) fn main_loop_reads_on() -> bool {
    match FIRST_OPEN_FAILURE_AT.with(std::cell::Cell::get) {
        None => true,
        // #6781: a failure a read has reached is counted whatever the location of the value that
        // read returned last: the closing event a file held back is read at the end of the text, a
        // position that names no later source, and the program's own `input` may have read it.
        Some(at) => {
            !LAZY_OPEN_FAILED.with(std::cell::Cell::get)
                && jq::current_input_location().is_none_or(|(source, _)| (source as usize) < at)
        }
    }
}

/// Counts, without a word, the directory in the middle of the list that jq's main loop stopped at
/// (#6646): the read of it failed, which makes the run exit 2, and what jq says of it comes on a
/// read after that one, which a loop that has stopped never makes. `source` is where the value that
/// stopped the loop was read, or where the program's own reads left the reader.
pub(super) fn count_directory_stopped_at(source: Option<u32>) {
    let source = source.or_else(|| jq::current_input_location().map(|(source, _)| source));
    if !source_is_past_open_failure(source) {
        return;
    }
    let first = FIRST_OPEN_FAILURE_AT.with(std::cell::Cell::get);
    PENDING_OPEN_FAILURES.with(|pending| {
        let mut pending = pending.borrow_mut();
        let at_directory = pending.front().is_some_and(|(at, failure)| {
            first.is_some_and(|first| at.checked_sub(1) == Some(first))
                && failure.kind == InputFileErrorKind::Directory { last: false }
        });
        if at_directory {
            pending.pop_front();
            LAZY_OPEN_FAILED.with(|seen| seen.set(true));
        }
    });
}

/// Whether a value read from `source` (a position among the files that opened, as a location's
/// source tag counts them) is the one that took jq's reader past a file that did not open, after
/// which its main loop reads no further input (#6464).
pub(super) fn source_is_past_open_failure(source: Option<u32>) -> bool {
    match (FIRST_OPEN_FAILURE_AT.with(std::cell::Cell::get), source) {
        (Some(at), Some(source)) => source as usize >= at,
        _ => false,
    }
}

/// Whether the `--stream` events are read a chunk at a time (#5498): the reader serves them to the
/// program as it asks (`-n` with `input`/`inputs`, or a plain walk the driver loop pops), so it
/// need not hold the files. `--validate` reads the bytes whole, and `-s` holds every event anyway.
/// #8114: so is `--seq --stream` (and `--seq --stream-errors`), whose every run without `-s` reads
/// through the queue ([`seq_faults_by_queue`]): it read the stream whole and held every event of it
/// before the program ran ([`jq_stream_errors::read_seq`](crate::cli::jq_stream_errors::read_seq)),
/// 258 MiB for a 10 MB stream where jq 1.7.1 holds 2.4 MiB.
pub(super) fn stream_read_in_chunks(args: &JqCommand, track_eof: bool) -> bool {
    let json_input_mode = args.input_dsv.is_none() && !args.raw_input;
    json_input_mode
        && !args.validate
        && !args.slurp
        && track_eof
        && (args.stream || args.stream_errors)
        && (args.seq || args.null_input || walk_by_stream_reader(args))
}

/// The input files that opened, how to open each again for the reader, and what the reader says
/// when it asks past the last of them ([`open_chunked_inputs`]).
pub(super) type ChunkedInputs = (
    Vec<PathBuf>,
    Vec<crate::cli::jq_stream_errors::Opener>,
    crate::cli::jq_stream_errors::Tail,
    bool,
);

/// Wraps `open` so that the reader, on reaching the source, first says what jq says of the files
/// that would not open before it (#6485): jq reports a file when its reader gets there, and one
/// the reader never reaches, past a fault or a program that stopped asking, is not reported.
pub(super) fn report_unopened_before(
    failures: Vec<InputFileOpenError>,
    open: crate::cli::jq_stream_errors::Opener,
) -> crate::cli::jq_stream_errors::Opener {
    if failures.is_empty() {
        return open;
    }
    Box::new(move || {
        report_lazy_open_failures(&failures);
        open()
    })
}

/// Reports `failures` as reached by the reader, which makes the run exit 2 ([`LAZY_OPEN_FAILED`]).
pub(super) fn report_lazy_open_failures(failures: &[InputFileOpenError]) {
    for failure in failures {
        // A directory said last is reported here too: the reader asked past it (#6472 only keeps
        // quiet for a run that ends at it).
        failure.report();
        LAZY_OPEN_FAILED.with(|seen| seen.set(true));
    }
}
