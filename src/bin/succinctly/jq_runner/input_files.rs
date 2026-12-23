//! Opening and reading the input files and standard input.

use super::*;

/// Open the main input files, or stdin, for the stream reader (#5498): a source that does not
/// open is reported and left out, as [`read_input_files`] does (#5472).
///
/// Each file is probed with a read of its first bytes and closed, so a file that opens but cannot
/// be read (a directory) fails here with the message `std::fs::read` gave. The reader opens
/// each file when it gets to it and drops it when it is read, so a run over many files holds one.
/// A pipe or socket named by path is the exception (#7295), and since #7737 a device (a terminal named
/// as `/dev/pts/N` or `/dev/stdin`): it cannot be opened again or seeked, so the probe's handle is kept
/// (until the reader gets to it) and read on from the probe.
/// Stdin is read for its first bytes and kept.
///
/// Each opener reads its source from its first byte, a BOM included: the reader model matches the
/// mark as jq's parser does, in the first `fgets` read of the source (#7569), across the first
/// sources with bytes (#7566), and a stream that ends inside it is empty input (#7454).
pub(super) fn open_chunked_inputs(files: &[PathBuf]) -> Result<ChunkedInputs> {
    let mut opened = Vec::with_capacity(files.len());
    let mut openers: Vec<crate::cli::jq_stream_errors::Opener> =
        Vec::with_capacity(files.len().max(1));
    if files.is_empty() {
        let pushed_back = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take());
        let mut stdin =
            std::io::Cursor::new(pushed_back.unwrap_or_default()).chain(super::stdin_offset::Stdin);
        // #7126: standard input that cannot be read is an empty one and ends the run with exit 2.
        let head = if crate::cli::stdin_access::unreadable() {
            note_stdin_read_failed();
            Vec::new()
        } else {
            read_head(&mut stdin).unwrap_or_else(|_| {
                note_stdin_read_failed();
                Vec::new()
            })
        };
        openers.push(Box::new(move || {
            let rest = std::io::Cursor::new(head).chain(stdin);
            Ok(Box::new(std::io::BufReader::with_capacity(64 * 1024, rest)))
        }));
        return Ok((opened, openers, Vec::new(), false));
    }
    // The files that would not open since the last one that did: said when the reader reaches
    // the next source, or its end (#6485).
    let mut unopened: Vec<InputFileOpenError> = Vec::new();
    let mut dash_seen = false;
    for (at, path) in files.iter().enumerate() {
        if is_stdin_dash(path) {
            // `-` is standard input: the first one holds it all (kept whole), a later one is empty.
            let first = !std::mem::replace(&mut dash_seen, true);
            let (bytes, failed) = if first {
                dash_stdin_read()
            } else {
                (Vec::new(), false)
            };
            opened.push(path.clone());
            openers.push(report_unopened_before(
                std::mem::take(&mut unopened),
                // #7126: a standard input that failed ends the run with exit 2 once the reader gets to it.
                Box::new(move || {
                    if failed {
                        note_stdin_read_failed();
                    }
                    Ok(Box::new(std::io::Cursor::new(bytes)))
                }),
            ));
            continue;
        }
        let probed = std::fs::File::open(path)
            .and_then(|mut file| {
                let head = read_head(&mut file)?;
                // #8114: the first source is the one the reader opens first, so its probed handle
                // is read on from where the probe stopped, which saves the reopen (an `lseek`, a
                // `close` and an `open`: about 190,000 instructions, 0.6% of a `--seq --stream` run
                // at startup). Only in a one-file run: with more files, the held descriptor would
                // stay open while the probe opens the rest, and a run with one free descriptor
                // could no longer open its second file (#7477).
                let keep = (at == 0 && files.len() == 1) || probe_keeps_handle(&file);
                if !keep {
                    // A path naming a held descriptor (`/dev/stdin`, `/dev/fd/7`) opens as that
                    // descriptor on macOS, sharing its offset, which the probe moved: back to where
                    // it stood, so the reopen reads the stream from there, as jq does (#7568).
                    let back = -i64::try_from(head.len()).unwrap_or(0);
                    let _ = std::io::Seek::seek(&mut file, std::io::SeekFrom::Current(back));
                }
                Ok((head.len() < 3, keep, file, head))
            })
            .map(|(at_end, keep, file, head)| {
                // #7295: a pipe or socket named by path (`/dev/stdin`, `/dev/fd/0`, a FIFO), and a
                // device (#7737: a terminal), cannot be seeked, and what the probe read is gone from
                // it: the handle is kept and read on from
                // where the probe stopped, unless the probe met the end of it (then the head is all of it).
                let kept = keep.then_some((!at_end).then_some(file));
                (head, kept)
            })
            .map_err(|e| InputFileOpenError::from_io(path, &e, at + 1 == files.len()));
        match probed {
            Ok((head, kept)) => {
                let path = path.clone();
                opened.push(path.clone());
                openers.push(report_unopened_before(
                    std::mem::take(&mut unopened),
                    Box::new(move || {
                        if let Some(file) = kept {
                            let front = std::io::Cursor::new(head);
                            let rest: Box<dyn std::io::Read> = match file {
                                Some(file) => Box::new(front.chain(file)),
                                None => Box::new(front),
                            };
                            return Ok(
                                Box::new(std::io::BufReader::with_capacity(64 * 1024, rest))
                                    as Box<dyn std::io::BufRead>,
                            );
                        }
                        let file = std::fs::File::open(&path)?;
                        Ok(Box::new(std::io::BufReader::with_capacity(64 * 1024, file)))
                    }),
                ));
            }
            // #6472: a directory is a source with no bytes, past which jq's reader has moved.
            Err(e) if e.is_directory() => {
                // #6680: the main loop ends at the read that fails, which delivers an event the
                // file before it held back (`[1,2]` with no newline), so that read is the source
                // it stops at.
                note_open_failure_at(opened.len());
                opened.push(path.clone());
                // jq counts the failure when its read of the directory fails, and says so on the
                // read after it: the run fails once the reader gets here, whether or not it goes on.
                openers.push(report_unopened_before(
                    std::mem::take(&mut unopened),
                    Box::new(|| {
                        LAZY_OPEN_FAILED.with(|seen| seen.set(true));
                        Ok(Box::new(std::io::Cursor::new(Vec::new())))
                    }),
                ));
                unopened.push(e);
            }
            // #6680: a file that did not open, in the middle of the list, is an empty read to jq's
            // reader, as a directory is: the event the file before it held back is read there, and
            // the main loop ends at it. The last file named is the tail's, a source of its own
            // already (#6004).
            Err(e) if at + 1 < files.len() => {
                note_open_failure_at(opened.len());
                opened.push(path.clone());
                openers.push(report_unopened_before(
                    std::mem::take(&mut unopened),
                    Box::new(move || {
                        report_lazy_open_failures(&[e]);
                        Ok(Box::new(std::io::Cursor::new(Vec::new())))
                    }),
                ));
            }
            Err(e) => {
                note_open_failure_at(opened.len());
                unopened.push(e);
            }
        }
    }
    // #6004: the last file named, when it did not open, is a source of its own in jq's reader, so
    // the last file that did open does not end the stream: a number at its end waits for the next
    // read, which opens the one that failed. A directory opened, and is a source already.
    let tail_is_source = unopened
        .last()
        .is_some_and(|failure| !failure.is_directory());
    // #6531: and `input_filename` names it from there on, once `get_inputs` hands it to the
    // locations.
    if let Some(failure) = unopened.last().filter(|_| tail_is_source) {
        let name = input_display_name(&failure.path);
        UNOPENED_TAIL_NAME.with(|tail| *tail.borrow_mut() = Some(name));
    }
    let tail: crate::cli::jq_stream_errors::Tail = if unopened.is_empty() {
        Vec::new()
    } else if tail_is_source {
        vec![Box::new(move || report_lazy_open_failures(&unopened))]
    } else {
        // A directory last has been read, and counted: what jq says of it comes on a read after
        // that one, which `jq -c --stream .` never makes and `[inputs]` does (#6624). The `input`
        // queue's reads place it ([`reach_last_directory`]), as they do on the other routes
        // (#6615), so it waits there for the read that reaches it.
        let at = opened.len();
        PENDING_OPEN_FAILURES.with(|pending| {
            pending
                .borrow_mut()
                .extend(unopened.into_iter().map(|failure| (at, failure)));
        });
        Vec::new()
    };
    Ok((opened, openers, tail, tail_is_source))
}

/// Whether the probe's handle on a source is the one the reader reads on: a source that gives its
/// bytes once ([`read_as_stream`]): a pipe or a socket (#7295), and since #7737 a device too. A
/// terminal named by its path (`/dev/pts/N`, `/dev/ttysNNN`, or `/dev/stdin` on one) cannot be seeked,
/// so a reopen lost the bytes the probe read and went on after them. A regular file and a handle
/// whose type cannot be read are reopened and seeked, as they always were, and so hold no descriptor
/// between the probe and the read.
#[cfg(unix)]
fn probe_keeps_handle(file: &std::fs::File) -> bool {
    file.metadata()
        .is_ok_and(|meta| read_as_stream(meta.file_type()))
}

#[cfg(not(unix))]
fn probe_keeps_handle(_file: &std::fs::File) -> bool {
    false
}

/// The first three bytes of `reader`, or fewer at its end.
pub(super) fn read_head(reader: &mut impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(3);
    let mut byte = [0u8; 3];
    while head.len() < 3 {
        match reader.read(&mut byte[..3 - head.len()]) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&byte[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(head)
}

/// A read of standard input failed, or it cannot be read at all (`jq . 0>>file`, `jq . 0<&-`,
/// `jq . < /`): jq reads what it got (nothing, for a descriptor it cannot read), says nothing, and
/// exits 2 once the run is over, whatever the program left (#7126).
pub(super) fn note_stdin_read_failed() {
    INPUT_READ_FAILED.with(|failed| failed.set(true));
}

/// Read stdin to bytes. A stdin that cannot be read (closed, write-only, a directory) is an empty
/// one that ends the run with exit 2, as it does in jq (#7126), and so is the end of one that
/// failed part-way, after the bytes it gave.
pub(super) fn read_stdin_bytes() -> Result<Vec<u8>> {
    let (bytes, failed) = read_stdin_bytes_unreported();
    if failed {
        note_stdin_read_failed();
    }
    Ok(bytes)
}

/// [`read_stdin_bytes`] without noting a failure: the bytes read, and whether the read failed. For
/// a caller that notes it when jq's reader reaches the source, not when the source is opened.
fn read_stdin_bytes_unreported() -> (Vec<u8>, bool) {
    // Rust's `stdin` reads a descriptor it cannot read as empty, which hides the failure.
    if crate::cli::stdin_access::unreadable() {
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take());
        STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow_mut().take());
        return (Vec::new(), true);
    }
    if let Some(bytes) = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()) {
        let error = STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow_mut().take());
        if let Some(error) = &error {
            abort_if_out_of_memory(error);
        }
        return (bytes, error.is_some());
    }
    let mut buf = Vec::new();
    // What `read_to_end` appended before a failure stays in `buf`.
    // #7455: read by a reader that counts what it took, for where the run leaves the descriptor.
    let read = super::stdin_offset::Stdin.read_to_end(&mut buf);
    // #7576: room that could not be had is jq's `cannot allocate memory`, not an input that ends early.
    if let Err(error) = &read {
        abort_if_out_of_memory(error);
    }
    (buf, read.is_err())
}

/// Whether an input file argument is `-`, which jq reads as standard input (#6023).
pub(super) fn is_stdin_dash(path: &Path) -> bool {
    path.as_os_str() == "-"
}

thread_local! {
    /// What standard input held when a `-` input first asked for it (#6023). A route can read the
    /// file list, decline it and leave the next route to read it again; stdin can be read once, so
    /// the bytes are kept and each pass over the list hands them to its first `-` again.
    pub(super) static DASH_STDIN: RefCell<Option<(Vec<u8>, bool)>> = const { RefCell::new(None) };
}

/// Standard input as the first `-` of a pass over the input files sees it: all of it. A later `-`
/// in the same pass reads nothing, as jq's does (its stdin is spent).
pub(super) fn dash_stdin_bytes() -> Result<Vec<u8>> {
    let (bytes, failed) = dash_stdin_read();
    if failed {
        note_stdin_read_failed();
    }
    Ok(bytes)
}

/// [`dash_stdin_bytes`] with the failure of the read left to the caller (#7126): the stream reader notes it
/// when it reaches the source, as jq's reader does, so a `-` the program never gets to (`jq -n input
/// f.json -`) does not end the run with exit 2.
fn dash_stdin_read() -> (Vec<u8>, bool) {
    DASH_STDIN.with(|cache| {
        cache
            .borrow_mut()
            .get_or_insert_with(read_stdin_bytes_unreported)
            .clone()
    })
}

/// How an input file is named in `input_filename` and in error locations: jq calls `-` `<stdin>`.
///
/// A name that is not UTF-8 reads as jq's `jv_string` makes it, each bad sequence one U+FFFD by
/// jq's rule (#7426).
pub(super) fn input_display_name(path: &Path) -> String {
    if is_stdin_dash(path) {
        "<stdin>".to_string()
    } else {
        crate::cli::jq_word_text(path.as_os_str())
    }
}

/// Read a file to bytes.
///
/// A file `std::fs::read` cannot open is an [`InputFileOpenError`], not a
/// generic `anyhow` failure: jq reports a main input it cannot open with its
/// own one-line diagnostic at exit 2, so the call sites convert it back
/// (via [`report_unopenable_input`])
/// rather than letting it escape as `Error: .../Caused by:` at exit 1
/// (#3098).
fn read_file_bytes(path: &Path, last: bool) -> std::result::Result<Vec<u8>, InputFileOpenError> {
    std::fs::read(path).map_err(|e| {
        abort_if_out_of_memory(&e);
        InputFileOpenError::from_io(path, &e, last)
    })
}

/// jq's answer to an allocation that fails: `jv_mem_alloc`'s `memory_exhausted` prints `jq: error:
/// cannot allocate memory` and calls `abort()`, which a shell reports as exit 134 (src/jv_alloc.c at
/// jq-1.7.1 and jq-1.8.2). Captured from jq 1.7.1 under a `ulimit -v` smaller than an input it reads
/// whole (`-s`, `-R -s`, `--slurpfile`, `--rawfile`, `-f`, standard input) (#7576).
///
/// An input read whole is read before anything runs, so there is no output to lose. The rest of a
/// stream read whole after its windows (a `--seq` tail, text that is not UTF-8) can fail after output
/// was written: what the output buffer holds is lost then, as jq's `abort()` loses what its `stdout`
/// buffer holds.
pub(super) fn abort_cannot_allocate() -> ! {
    // patchcov: coverage tolerate reason="a run that aborts writes no coverage profile (#7576)"
    use std::io::Write;
    let _ = std::io::stderr().write_all(b"jq: error: cannot allocate memory\n");
    std::process::abort()
    // patchcov: coverage end
}

/// [`abort_cannot_allocate`] when `error` is an allocation that failed (`std::fs::read` reserves a
/// file's length at once, and `read_to_end` each step it grows by, with `try_reserve`) (#7576). That
/// failure used to read as a file that would not open (`Could not open file ...: out of memory`), or as
/// standard input ending early, and the run went on over the input as if it were empty or short:
/// `-s length` printed `0`.
pub(super) fn abort_if_out_of_memory(error: &std::io::Error) {
    if error.kind() == std::io::ErrorKind::OutOfMemory {
        abort_cannot_allocate(); // patchcov: coverage tolerate-line reason="a run that aborts writes no coverage profile (#7576)"
    }
}

/// Whether the plain JSON reader reads the input: not `--seq`, `--validate`, `-R` or DSV.
pub(super) fn reads_plain_json(args: &JqCommand) -> bool {
    !args.seq && !args.validate && !args.raw_input && args.input_dsv.is_none()
}

/// Skip the UTF-8 byte-order mark at the front of the JSON input stream (#5291).
///
/// jq's parser consumes a leading `EF BB BF` before it looks at a token
/// (`jv_parser_set_buf`), so a BOM-prefixed file (PowerShell's `Out-File`,
/// Notepad, .NET serializers) parses like the same file without it. The
/// parser is one for the whole run, over every input file as a single byte
/// stream (#4305), so only the very start of the stream is skipped: a BOM at
/// the front of a later file is a byte in the middle of a value there, and
/// stays one. An empty file contributes no bytes, so the BOM may sit at the
/// front of the first file that has any, and the mark itself may be cut across
/// the first files with bytes (#7566): jq's parser matches it a byte at a time.
/// A stream that ends inside the mark is empty input, not a fault (#7454).
///
/// `-R` and `--seq` never come through here: raw input is never parsed, and
/// the `--seq` reader accounts for the BOM itself (`bom_prefix`), including
/// the malformed forms.
///
/// The cuts are handed back, one per file (empty when there is no mark): jq's `fgets` still reads
/// the mark, so the reads of a file's first line start that many bytes before its text (#7569).
pub(super) fn strip_leading_json_bom<'a>(
    raws: impl Iterator<Item = &'a mut Vec<u8>>,
) -> Vec<usize> {
    let raws: Vec<&mut Vec<u8>> = raws.collect();
    let cuts = crate::cli::front_matter::stream_bom_cuts(raws.iter().map(|raw| raw.as_slice()));
    for (raw, &cut) in raws.into_iter().zip(&cuts) {
        raw.drain(..cut);
    }
    cuts
}

/// Puts the BOM cuts [`strip_leading_json_bom`] made on the seams of the `files` files, as each
/// file's [`Seam::lead`] (#7569), filling an empty list of seams with [`Seam::NONE`] when there is a
/// mark to record.
pub(super) fn note_bom_leads(seams: &mut Vec<Seam>, cuts: &[usize], files: usize) {
    if cuts.iter().all(|&cut| cut == 0) {
        return;
    }
    if seams.is_empty() {
        seams.resize(files, Seam::NONE);
    }
    for (seam, &cut) in seams.iter_mut().zip(cuts) {
        seam.lead = cut;
    }
}

/// Each of `raws` past the cut [`crate::cli::front_matter::stream_bom_cuts`] gives it: the text
/// jq's parser reads of each file of a stream that starts with a BOM (#5291, #7566).
pub(super) fn past_stream_bom(raws: &[Vec<u8>]) -> Vec<&[u8]> {
    let cuts = crate::cli::front_matter::stream_bom_cuts(raws.iter().map(Vec::as_slice));
    raws.iter()
        .enumerate()
        .map(|(at, raw)| &raw[crate::cli::front_matter::bom_cut_at(&cuts, at)..])
        .collect()
}

/// A main input file [`read_file_bytes`] couldn't open (#3098).
///
/// jq reports an unreadable main input with `jq: error: Could not open file
/// <path>: <detail>` at exit 2 (`USAGE_ERROR`) -- not the generic exit-1
/// `Error: .../Caused by:` block -- confirmed live against jq 1.7.1 for
/// both a plain `jq '.' file` invocation and `jq 'inputs' file`. Modeled on
/// [`MalformedJsonError`]: a concrete `std::error::Error` the `anyhow`
/// channels in `run_jq`/`get_inputs` carry so the call sites can `downcast`
/// it back into jq's own diagnostic shape. The `error:` prefix (present
/// here, absent from `-f`'s own "Could not open" wording -- see
/// [`get_filter`]) lives in `Display`, so the same string paints the whole
/// [`report_usage_error`] line.
#[derive(Debug)]
pub struct InputFileOpenError {
    pub(super) path: PathBuf,
    pub(super) detail: String,
    pub(super) kind: InputFileErrorKind,
}

/// Where a main input file failed (#6472).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InputFileErrorKind {
    /// It would not open: `jq: error: Could not open file <path>: <detail>`.
    Open,
    /// A directory. `fopen` succeeds on one and the first read fails with `EISDIR`, so jq's reader
    /// has the file open and finds `ferror` set when it asks for more input, which is when it
    /// prints `jq: error: Is a directory`. It never asks after the last file, so `last` says
    /// whether any file follows, and the message is left out when none does. The exit status is 2
    /// once a read has reached it (`state->failures`): a `-n` program that stops reading earlier
    /// exits 0, and a read after the one that reached it still prints the message (#6615).
    Directory { last: bool },
}

/// `EISDIR`, the errno a read of a directory fails with on Linux and on macOS (`std`'s
/// `ErrorKind::IsADirectory` needs a newer Rust than the crate's).
pub(super) const EISDIR: i32 = 21;

impl InputFileOpenError {
    pub(super) fn new(path: &Path, detail: String) -> Self {
        Self {
            path: path.to_path_buf(),
            detail,
            kind: InputFileErrorKind::Open,
        }
    }

    /// The failure of `error` on `path`, which is the last file given when `last`: a directory
    /// when the read said so (#6472).
    pub(super) fn from_io(path: &Path, error: &std::io::Error, last: bool) -> Self {
        let mut failure = Self::new(path, strerror_only(error));
        if error.raw_os_error() == Some(EISDIR) {
            failure.kind = InputFileErrorKind::Directory { last };
        }
        failure
    }

    /// [`report_usage_error`] of the failure, naming the file by the bytes of its argv word, as jq's
    /// `fprintf` does (#7426); [`Display`](std::fmt::Display) can only show their lossy text.
    pub(super) fn report(&self) {
        match self.kind {
            InputFileErrorKind::Open => {
                let mut message = b"error: Could not open file ".to_vec();
                message.extend_from_slice(&crate::cli::os_word_bytes(self.path.as_os_str()));
                message.extend_from_slice(format!(": {}", self.detail).as_bytes());
                report_usage_error_bytes(&message);
            }
            InputFileErrorKind::Directory { .. } => report_usage_error(&self.to_string()),
        }
    }

    /// Whether the file is a directory: it opened, and is a source of no bytes (#6472).
    pub(super) fn is_directory(&self) -> bool {
        matches!(self.kind, InputFileErrorKind::Directory { .. })
    }

    /// Whether the file is a directory given last (#6472).
    pub(super) fn is_last_directory(&self) -> bool {
        self.kind == InputFileErrorKind::Directory { last: true }
    }
}

impl std::fmt::Display for InputFileOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            InputFileErrorKind::Open => write!(
                f,
                "error: Could not open file {}: {}",
                self.path.display(),
                self.detail
            ),
            InputFileErrorKind::Directory { .. } => write!(f, "error: {}", self.detail),
        }
    }
}

impl std::error::Error for InputFileOpenError {}

/// Report an [`InputFileOpenError`] the way jq does and answer with the exit
/// code jq takes for it: `jq: error: Could not open file <path>: <detail>`,
/// exit 2 (`USAGE_ERROR`) (#3098).
///
/// jq carries on with the other files and exits 2 at the end, so this only reports and notes
/// the failure in `open_failed` (#5472).
pub(super) fn report_unopenable_input(e: &InputFileOpenError, open_failed: &mut bool) {
    // #6472: jq's reader does not ask for more after the last file, so a directory there is not
    // reported, but it still fails the run. A read that asks again after reaching it does say it,
    // which the deferred reads follow outside a slurp ([`reach_last_directory`], #6615).
    // #6604: but a slurp's extra read does read it.
    let by_slurp_read = SLURP_DIRECTORY_READ.with(std::cell::Cell::get)
        && REPORTED_BY_READ.with(std::cell::Cell::get);
    if by_slurp_read || !e.is_last_directory() {
        e.report();
    }
    *open_failed = true;
}

/// The input files that opened, and the bytes of each tagged with its position among them
/// (`None` for stdin) ([`get_inputs`]).
pub(super) type OpenedInputs = (Vec<PathBuf>, Vec<(Option<usize>, Vec<u8>)>);

/// The input files that did not open, each with the number of files that opened before it
/// ([`read_input_files`]).
pub(super) type OpenFailures = Vec<(usize, InputFileOpenError)>;

/// Read every main input file, setting aside each one that will not open and carrying on with
/// the rest (#5472). jq's `jq: error: Could not open file ...` is one line per file, the run
/// still reads the others, and its exit status is 2 at the end.
///
/// The files returned are the ones that opened, paired index for index with the bytes, so a
/// source tag and `input_filename` name the right file. A failure is `(index, error)`, where
/// the index is how many files opened before it: the position it sits at among them. It is
/// the caller that reports it ([`report_open_failures`]), because jq reports a file when its
/// reader reaches it, and the run can end before that.
///
/// With `stops_at_broken_mark` (the routes jq's JSON parser reads, [`stops_at_broken_mark`]) the
/// read stops at a file the byte-order mark at the front of the stream breaks off in (#7851): jq's
/// parser faults there with `Malformed BOM`, its main loop stops, and its reader never opens the
/// files after it, so none of them is reported and a `(at FILE:0)` names that file.
pub(super) fn read_input_files(
    files: &[PathBuf],
    failed_as_sources: bool,
    stops_at_broken_mark: bool,
) -> (Vec<PathBuf>, Vec<Vec<u8>>, OpenFailures) {
    let mut opened = Vec::with_capacity(files.len());
    let mut raws = Vec::with_capacity(files.len());
    let mut failures = Vec::new();
    let mut dash_seen = false;
    let mut mark = crate::cli::front_matter::StreamBomMatch::default();
    for (at, path) in files.iter().enumerate() {
        let read = if is_stdin_dash(path) {
            // `-` is standard input: the first one holds it all, a later one is empty.
            let first = !std::mem::replace(&mut dash_seen, true);
            if first {
                dash_stdin_bytes().map_err(|e| InputFileOpenError::new(path, e.to_string()))
            } else {
                Ok(Vec::new())
            }
        } else {
            read_file_bytes(path, at + 1 == files.len())
        };
        match read {
            Ok(raw) => {
                let broke = stops_at_broken_mark && mark.breaks_in(&raw);
                opened.push(path.clone());
                raws.push(raw);
                if broke {
                    break;
                }
            }
            // #6472: a directory is an input file that has no bytes, and what jq says of it
            // comes once its reader moves on, so it stands between this file and the next.
            Err(e) if e.is_directory() => {
                opened.push(path.clone());
                raws.push(Vec::new());
                failures.push((opened.len(), e));
            }
            // #6646: to jq's reader a file that did not open in the middle of the list is an
            // empty read, as a directory is, so a stream reader has the file as a source with no
            // bytes: what the file before it held back is read there.
            Err(e) if failed_as_sources && at + 1 < files.len() => {
                failures.push((opened.len(), e));
                opened.push(path.clone());
                raws.push(Vec::new());
            }
            Err(e) => failures.push((opened.len(), e)),
        }
    }
    (opened, raws, failures)
}

/// Whether [`read_input_files`] stops at a file the byte-order mark at the front of the stream breaks
/// off in (#7851): the routes jq's JSON parser reads, `--stream` included. `--seq` goes on past a
/// parse fault, `-R` and `--input-dsv` have no mark to match, and `--validate` checks each file.
pub(super) fn stops_at_broken_mark(args: &JqCommand) -> bool {
    reads_plain_json(args)
}

/// A source that failed part-way ends there: jq reports it and exits 2 (#5498).
pub(super) fn report_input_read_failure(error: &std::io::Error) {
    eprintln!("jq: error: {}", strerror_only(error));
    INPUT_READ_FAILED.with(|failed| failed.set(true));
}

/// Whether `meta` is the file standard input is open on, which a path names as `/dev/stdin`, a
/// symlink to it or `/dev/fd/0`. The run would read it again from its start, where a stdin that
/// something has already read from (or that shares its offset with the path, as on macOS) is
/// somewhere else, and the fault's wording would cover bytes the run never read; where the path opens
/// the file again from its start instead, both tools read it from there ([`shares_stdin`], #7698).
#[cfg(unix)]
pub(super) fn names_stdin(meta: &std::fs::Metadata) -> bool {
    use std::os::fd::AsFd;
    names_descriptor(std::io::stdin().as_fd(), meta)
}

/// Whether `path`, whose file is `meta`, is the file standard input is open on and a new open of it
/// shares descriptor 0's offset. A path that names the file and opens it again from its start (Linux's
/// `/dev/stdin`, `/dev/fd/0` and `/proc/self/fd/0`, which are `/proc/self/fd` links whose `stat` is the
/// file's own, and the file's own name) is read as any named file is, from its start, and leaves
/// descriptor 0 alone, as jq's `fopen` of it does (#7698). Decided by how the open behaves, not by the
/// platform. (macOS's `/dev/stdin` and `/dev/fd/0` do share the offset, but their `stat` names the
/// descriptor file system's device, so [`names_stdin`] does not match them: they are read from where
/// the offset stands, as `/dev/fd/7` is, #7446.) The open is made only for a path [`names_stdin`]
/// already matched, so an ordinary named file costs nothing more.
pub(super) fn shares_stdin(path: &Path, meta: &std::fs::Metadata) -> bool {
    names_stdin(meta) && !super::stdin_offset::opens_apart_from_stdin(path)
}

/// Whether `meta` is the file descriptor `fd` is open on.
#[cfg(unix)]
fn names_descriptor(fd: std::os::fd::BorrowedFd<'_>, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    file_identity(fd) == Some((meta.dev(), meta.ino()))
}

/// The device and inode of the file the descriptor `fd` is open on.
#[cfg(unix)]
fn file_identity(fd: std::os::fd::BorrowedFd<'_>) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fd.try_clone_to_owned()
        .ok()
        .map(std::fs::File::from)
        .and_then(|held| held.metadata().ok())
        .map(|held| (held.dev(), held.ino()))
}

/// The files the run's own descriptors are open on: standard input, output and error, which
/// [`names_stdin`] and [`names_output`] ask of one file. A list of hundreds of files asks of each, and
/// each such question duplicates a descriptor to read its `fstat` (three descriptors, so nine system
/// calls a file, more than the rest of judging one), where this asks once ([`RunFiles::names`]).
#[cfg_attr(not(unix), allow(dead_code))] // read only by the Unix descriptor checks
pub(super) struct RunFiles(pub(super) Vec<(u64, u64)>);

impl RunFiles {
    #[cfg(unix)]
    pub(super) fn new() -> Self {
        use std::os::fd::AsFd;
        Self(
            [
                file_identity(std::io::stdin().as_fd()),
                file_identity(std::io::stdout().as_fd()),
                file_identity(std::io::stderr().as_fd()),
            ]
            .into_iter()
            .flatten()
            .collect(),
        )
    }

    #[cfg(not(unix))]
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    /// Whether `meta` is a file standard input, output or error is open on.
    #[cfg(unix)]
    pub(super) fn names(&self, meta: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        self.0.contains(&(meta.dev(), meta.ino()))
    }

    #[cfg(not(unix))]
    pub(super) fn names(&self, _: &std::fs::Metadata) -> bool {
        false
    }
}

/// Whether `meta` is a file the run writes its output or errors to (`jq . f 1<>f`, `>> f`): the windows
/// are read a few at a time while the output is written, so output landing in the file would be read, or
/// would overwrite bytes not yet read, where the whole-file route had read all of it first (#7024).
#[cfg(unix)]
pub(super) fn names_output(meta: &std::fs::Metadata) -> bool {
    use std::os::fd::AsFd;
    names_descriptor(std::io::stdout().as_fd(), meta)
        || names_descriptor(std::io::stderr().as_fd(), meta)
}

#[cfg(not(unix))]
pub(super) fn names_output(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(not(unix))]
pub(super) fn names_stdin(_: &std::fs::Metadata) -> bool {
    false
}
