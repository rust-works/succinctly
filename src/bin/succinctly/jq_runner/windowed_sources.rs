//! Which inputs are read a window at a time.

use super::*;

/// The smallest file `-R` reads a window at a time (#7023), and the fewest bytes between them several
/// files need for `-R` or a program reading `input`/`inputs` to read them so (#7024): below it the input
/// is read whole as before.
pub(super) fn raw_window_min_bytes() -> u64 {
    #[cfg(test)]
    if let Some(bytes) = LAZY_RAW_MIN_OVERRIDE.with(std::cell::Cell::get) {
        return bytes;
    }
    window::min_windowed_file_bytes()
}

#[cfg(test)]
thread_local! {
    /// Test-only: [`raw_window_min_bytes`] in its place, so a short file is read in windows.
    pub(super) static LAZY_RAW_MIN_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The lone regular file `-R` reads a window at a time (#7023), opened; or `None` for a run that is not
/// one. `-R` is a line reader, so it needs no more of the text before a line than the number of line
/// breaks, which the producer keeps as it goes, and a stream of lines has no fault to word: every flag
/// that has the route read the stream whole (`--slurp`, `--validate`, DSV), and every shape
/// [`lone_regular_file`] turns down, keeps the route that reads it whole. The file is read to the end it
/// has when the reads get there, not to the length `stat` gave here, as jq reads it (#7446).
pub(super) fn lone_raw_windowed_file(args: &JqCommand, files: &[PathBuf]) -> Option<std::fs::File> {
    if !raw_window_flags(args) {
        return None;
    }
    let (path, _) = lone_regular_file(files, raw_window_min_bytes())?;
    std::fs::File::open(path).ok()
}

/// Whether `-R` may read its source a window at a time: every flag that has the route read the stream
/// whole (`--slurp`, `--validate`, `--seq`, the streaming parsers, DSV) turns it down. One test for the
/// file [`lone_raw_windowed_file`] judges and for standard input ([`raw_windowed_stdin`]), so the two
/// cannot drift apart.
pub(super) fn raw_window_flags(args: &JqCommand) -> bool {
    args.raw_input
        && !args.slurp
        && !args.stream
        && !args.stream_errors
        && !args.seq
        && args.input_dsv.is_none()
        && !args.validate
        && !lazy_route_forced_off()
}

/// What `-R` reads a window at a time: the source, how much of it is left when that is known, and the
/// bytes already read from it, which come first.
pub(super) type RawWindowed = (Box<dyn Read>, Option<u64>, Vec<u8>);

/// The sources `-R` reads a window at a time, one for each file in order, or `None` for a run that reads
/// its input whole: [`raw_windowed_source`]'s one, or several regular files named on the command line,
/// 4 MiB or more between them, judged as the plain route judges them (#7024). Up to
/// [`MAX_WINDOWED_FILES`] are opened to be judged and held from the start; a longer list is judged by
/// `stat` alone ([`judge_regular_paths`]) and each file is opened when the run reaches it
/// ([`window::OpenWhenRead`]), as jq opens them. Each
/// file's lines are decoded on their own, a line jq's reader runs on into the next file included, as jq
/// decodes them.
pub(super) fn raw_windowed_sources(
    args: &JqCommand,
    files: &[PathBuf],
) -> Option<Vec<RawWindowed>> {
    if files.len() < 2 {
        return raw_windowed_source(args, files).map(|source| vec![source]);
    }
    if !raw_window_flags(args) {
        return None;
    }
    let mut sources: Vec<RawWindowed> = Vec::with_capacity(files.len());
    if files.len() > MAX_WINDOWED_FILES {
        judge_regular_paths(files, raw_window_min_bytes())?;
        sources.extend(files.iter().enumerate().map(|(at, path)| {
            let reader = window::OpenWhenRead::new(path.clone(), at, at + 1 == files.len());
            let source: RawWindowed = (Box::new(reader), None, Vec::new());
            source
        }));
        // A file that will not open when the run reaches it is found by a read, which the hook
        // reports as the reads of the whole-file route's queue do ([`note_raw_open_failure`]).
        RAW_OPEN_FAILURES_POSSIBLE.with(|possible| possible.set(true));
        return Some(sources);
    }
    // No length: each file is read to the end it has when the reads get there, as jq reads it (#7223).
    judge_regular_files(files, raw_window_min_bytes(), |_, file, _| {
        sources.push((Box::new(file), None, Vec::new()));
    })?;
    Some(sources)
}

/// A file of a long list that `-R` (#7024) or `input`/`inputs` (#7197) reads did not open when the run
/// reached it ([`window::OpenWhenRead`]): jq's reader meets it as it moves on from the file before it, reports it
/// and exits 2, and its main loop reads no further after the next value. That is what the whole-file
/// route's failures do, which are known before the run starts and wait in [`PENDING_OPEN_FAILURES`] for
/// the reads to reach them; this one is found as the run goes, and joins them, `at` files in.
pub(super) fn note_raw_open_failure(path: &Path, at: usize, error: &std::io::Error, last: bool) {
    PENDING_OPEN_FAILURES.with(|pending| {
        pending
            .borrow_mut()
            .push_back((at, InputFileOpenError::from_io(path, error, last)));
    });
    note_open_failure_at(at);
}

/// The source `-R` reads a window at a time (#7023), or `None` for a run that reads its input whole: the
/// lone regular file named on the command line, or standard input when no file is named (#7024).
pub(super) fn raw_windowed_source(args: &JqCommand, files: &[PathBuf]) -> Option<RawWindowed> {
    if files.is_empty() {
        return if raw_window_flags(args) {
            raw_windowed_stdin()
        } else {
            None
        };
    }
    // No length: the file is read to the end it has when the reads get there (#7446).
    if let Some(file) = lone_raw_windowed_file(args, files) {
        return Some((Box::new(file), None, Vec::new()));
    }
    raw_windowed_named_pipe(args, files)
}

/// `-R`'s read of a lone input named on the command line that gives its bytes once (#7478): `-` as
/// standard input ([`raw_windowed_stdin`]), and a FIFO or socket by its path ([`named_pipe`]) as a pipe on
/// standard input is read, a window at a time once it holds one, so `-R -n input` over a producer that
/// never ends its stream answers at once, as jq does. A pipe that ends sooner hands its bytes to the
/// route that reads it whole ([`hand_back_short_pipe`]).
#[cfg(unix)]
fn raw_windowed_named_pipe(args: &JqCommand, files: &[PathBuf]) -> Option<RawWindowed> {
    if !raw_window_flags(args) {
        return None;
    }
    if let [path] = files {
        if is_stdin_dash(path) {
            return raw_windowed_stdin();
        }
    }
    let path = named_pipe(files)?;
    let file = std::fs::File::open(path).ok()?;
    let front = probe_pipe(&file, raw_window_min_pipe_bytes(), Some(path))?;
    Some((Box::new(file), None, front))
}

#[cfg(not(unix))]
fn raw_windowed_named_pipe(_args: &JqCommand, _files: &[PathBuf]) -> Option<RawWindowed> {
    None
}

/// Standard input for `-R` (#7024) when it is a regular file with [`raw_window_min_bytes`] or more left
/// from the offset it stands at (`jq -R . < log`), or a pipe or socket that holds a window or more
/// ([`raw_window_min_pipe_bytes`], `cat log | jq -R .`), or since #7737 a device that does
/// ([`read_as_stream`]: `jq -R . < /dev/urandom`, a terminal). A stream of lines has no fault to word, so
/// neither is read again: a duplicate of descriptor 0 is read from where it stands, and a run that stops
/// early leaves the descriptor where its last window ended, as jq does. A pipe's length is not known, so
/// its front is read to learn it ([`probe_stdin_pipe`]); one that ends sooner (a terminal's `^D`) is
/// handed to the route that reads it whole, as is every standard input [`stdin_to_window`] turns down.
#[cfg(unix)]
fn raw_windowed_stdin() -> Option<RawWindowed> {
    let (file, meta) = stdin_to_window()?;
    let kind = meta.file_type();
    if kind.is_file() {
        raw_windowed_regular_stdin(file, &meta, raw_window_min_bytes())
    } else if read_as_stream(kind) {
        raw_windowed_pipe(file, raw_window_min_pipe_bytes())
    } else {
        None
    }
}

#[cfg(not(unix))]
fn raw_windowed_stdin() -> Option<RawWindowed> {
    None
}

/// [`raw_windowed_stdin`] over a regular file it has judged: windowed when `min` bytes or more are left
/// from the offset the handle stands at ([`regular_stdin_left`]). It is read to its end as the file stands
/// when the reads get there, as the route that reads it whole reads it, so lines a writer appends while
/// the run reads are read too.
#[cfg(unix)]
pub(super) fn raw_windowed_regular_stdin(
    mut file: std::fs::File,
    meta: &std::fs::Metadata,
    min: u64,
) -> Option<RawWindowed> {
    regular_stdin_left(&mut file, meta, min)?;
    Some((Box::new(file), None, Vec::new()))
}

/// The fewest bytes a pipe on standard input holds for `-R` to read it a window at a time: one window
/// (256 KiB in every build that ships, #7412). The probe that learns it is held until its lines are
/// run, as the first window, so its size is the run's peak: four windows (1 MiB) held `-R` over a pipe
/// at 1.68 MiB of anonymous memory on the 7950X at every size from 1 MB to 100 MB, where the same lines
/// read from a file held 0.91 and jq 1.7.1 holds 0.84. A pipe that ends sooner is read whole, which
/// holds no more than the window would. A line reader has no certifying thread, so the plain route's
/// two windows ([`window::min_windowed_pipe_bytes`]) are not needed.
#[cfg(unix)]
pub(super) fn raw_window_min_pipe_bytes() -> u64 {
    lazy_window_bytes() as u64
}

/// [`raw_windowed_stdin`] over a pipe it has judged, which is windowed once it holds `min` bytes.
#[cfg(unix)]
pub(super) fn raw_windowed_pipe(file: std::fs::File, min: u64) -> Option<RawWindowed> {
    let front = probe_stdin_pipe(&file, min)?;
    Some((Box::new(file), None, front))
}

/// The regular file, or the several regular files (#7218), a `--seq` stream is read from a window at a time (#7082), in the shape
/// [`windowed_plain_file`] gives, with each RS byte read as a space, or the pipe on standard input
/// ([`windowed_seq_pipe`], #7164); or `None` for a run that is not one.
///
/// What the whole-file route does for a stream that is "clean" (see [`seq_plain_json_inputs`]) is blank
/// its RS bytes and read it as plain JSON, so this does the same a window at a time, and only for the
/// streams [`window::Reread::is_plain_seq_records`] can vouch for without holding the file: those of
/// RFC 7464's own framing, every record `RS value LF`. Any other stream, whatever it holds (a fault, a
/// truncated tail, records the strict validator turns down), is left to the route that walks it
/// whole, with the text untouched: the prepass reads the file by position and moves nothing. A
/// `--slurp` run holds every value anyway, and `--validate` and `-n` are other routes.
pub(super) fn windowed_seq_file(args: &JqCommand) -> Option<WindowedSource> {
    if args.slurp || args.validate || args.null_input || lazy_route_forced_off() {
        return None;
    }
    // #7218: several files are windowed when each is plain records on its own and ends in an LF (the
    // prepass says so, file by file), so what the join holds is what each file holds; any other list is
    // the whole-file route's.
    let files = get_input_files(args);
    SEQ_FILES_TAIL.with(|tail| *tail.borrow_mut() = None);
    SEQ_PIPE_TAIL.with(|tail| *tail.borrow_mut() = None);
    let Some((files, reader, reread)) =
        windowed_source(args, window::min_windowed_seq_file_bytes())
    else {
        // #7164: a pipe on standard input, which cannot be read twice, is certified as it is read.
        return files.is_empty().then(windowed_seq_pipe).flatten();
    };
    if reread.opens_files_by_path() {
        // #7221: a long list, whose files the run opens as it reaches them, is judged a file at a
        // time on the handle the run opened; from the first that is not plain records the stream is
        // the whole-file route's ([`hand_on_seq_files_tail`]).
        let slot = window::SeqFilesTailSlot::default();
        SEQ_FILES_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
        reread.blank_rs();
        return Some((
            files,
            reader.blanking_rs().certifying_seq_files(slot),
            reread,
        ));
    }
    // #7775: a program that can halt can stop at its first record, where jq has read no further, so no
    // file is read whole first to vouch for it: each is judged as the run reaches it, a lone one by
    // the gate of #7262, several as from a first file that is not plain (#7341).
    let plain = if PROGRAM_HALTS.with(std::cell::Cell::get) {
        if files.len() < 2 {
            drop(reader);
            return gated_seq_source(files);
        }
        0
    } else {
        reread.plain_seq_files()
    };
    // #7341: the first file not plain may be the first of all: the files from it are judged as the run
    // reaches them, and one that opens with an RS is read by a gate of its own.
    if files.len() > 1 && plain < files.len() {
        // #7279: several files the run holds, the first `plain` of them plain records ending in an LF: those
        // are read a window at a time, and the ones from the first that is not are judged as the run
        // reaches them, as for a long list; what is not read so is the whole-file route's
        // ([`hand_on_seq_files_tail`]).
        let slot = window::SeqFilesTailSlot::default();
        SEQ_FILES_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
        reread.blank_rs();
        return Some((
            files,
            reader.blanking_rs().stopping_seq_files_at(slot, plain),
            reread,
        ));
    }
    if plain < files.len().max(1) {
        // #7262: a lone source the prepass turns down is read as a `--seq` pipe is (#7164), up to its first
        // record that is not plain, so one bad record does not cost the whole stream its windows.
        drop(reader);
        return gated_seq_source(files);
    }
    reread.blank_rs();
    Some((files, reader.blanking_rs(), reread))
}

/// A lone `--seq` source that is a regular file (named, or on standard input) which the prepass of
/// [`windowed_seq_file`] could not vouch for (#7262): it holds a record that is not `RS value LF`, or
/// none at all. It is read as a `--seq` pipe is ([`window::WindowedFiles::seq_pipe`], #7164): from where it
/// stands, a window at a time while its records are plain, each certified when the RS after it is read. A
/// record that is not plain with plain records after it is read as jq's reader reads it, and the windows
/// carry on (#7322: a bad first record no longer costs the whole file). From the first the windows cannot
/// carry on after, the rest is read and handed to the route that walks a stream whole
/// ([`hand_on_seq_pipe_tail`]), where jq's reader stands after the records already run. A stream that is
/// not plain from its first byte is handed on whole, as that route would have read it. Several files are
/// [`window::WindowedFiles::stopping_seq_files_at`]'s, which gives such a file a gate of its own (#7341).
#[cfg(unix)]
fn gated_seq_source(files: Vec<PathBuf>) -> Option<WindowedSource> {
    use std::io::Seek;
    let mut file = match files.as_slice() {
        // A duplicate of descriptor 0, at the offset the prepass (which reads by position) left alone.
        [] => stdin_to_window()?.0,
        [path] => std::fs::File::open(path).ok()?,
        _ => return None, // patchcov: coverage tolerate-line reason="unreachable: several files go to stopping_seq_files_at before this is asked (#7341)"
    };
    // A file the whole-file route could not hold (a sparse file of terabytes) is that route's to report,
    // as it reads it before it runs anything (`jq: error: cannot allocate memory`, #7576): read here, the
    // records before the bad one would be run first.
    let start = file.stream_position().ok()?;
    let left = file.metadata().ok()?.len().saturating_sub(start);
    if !could_hold(left) {
        return None;
    }
    let block = window::window_bytes();
    let slot = window::SeqTailSlot::default();
    SEQ_PIPE_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
    Some((
        files,
        window::WindowedFiles::seq_pipe(std::rc::Rc::new(file), Vec::new(), block, slot),
        std::rc::Rc::new(window::Reread::seen(window::SeenFault::default())),
    ))
}

#[cfg(not(unix))]
fn gated_seq_source(_files: Vec<PathBuf>) -> Option<WindowedSource> {
    None
}

/// Whether `len` bytes can be allocated, as the whole-file route allocates a file it reads
/// (`std::fs::read` reserves the file's length at once and fails, not aborts, when it cannot). The room
/// is given back at once.
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) fn could_hold(len: u64) -> bool {
    usize::try_from(len).is_ok_and(|len| Vec::<u8>::new().try_reserve_exact(len).is_ok())
}

/// The regular files the plain route reads a window at a time (#6920), opened, and the means to read
/// them again for a fault's wording, with the file list the run then has (the paths, or none for a
/// standard input that is a regular file, #7024); or `None` for a run that is not one: a pipe, a
/// directory or a terminal, a list with a path that is not a regular file, files too small between them
/// to be worth it (a lone file of 4 MiB, or [`windowed_regular_files`]'s several), and every flag that has
/// the route read the stream whole (`--slurp`, `--validate`, `--seq`). A file that does not open here is
/// left to the route that reports it.
///
/// The path is judged by `stat`, which opens nothing: opening a named pipe (`<(cmd)`, `mkfifo`)
/// pairs with its writer, and a handle dropped on the way to another route would take the
/// writer's bytes with it. A path that names a descriptor the run already holds (`/dev/stdin`,
/// `/dev/fd/N`) is left alone too: the file it opens may share an offset with the descriptor on
/// some systems, so it is not read from its start, and the fault is worded from its start.
pub(super) fn windowed_plain_file(args: &JqCommand) -> Option<WindowedSource> {
    if args.slurp || args.validate || args.seq || args.null_input {
        return None;
    }
    windowed_source(args, window::min_windowed_file_bytes()).or_else(|| {
        // #7024: a pipe on standard input, read a window at a time with its first fault kept as it is
        // read (`--seq` over a pipe is [`windowed_seq_pipe`]'s, #7164).
        let files = get_input_files(args);
        if files.is_empty() {
            windowed_stdin_pipe()
        } else {
            // #7478: a lone pipe named on the command line, or `-`, is read as standard input is.
            windowed_named_pipe(&files)
        }
    })
}

/// What a route that reads its source a window at a time is handed: the file list the run then has,
/// the reader, and the means to read the stream again for a fault's wording.
pub(super) type WindowedSource = (
    Vec<PathBuf>,
    window::WindowedFiles,
    std::rc::Rc<window::Reread>,
);

/// The source [`windowed_plain_file`] and [`windowed_seq_file`] read a window at a time, once their own
/// flags have let the run through: a regular file of `min` bytes or more named on the command line
/// (4 MiB for the plain route, [`window::min_windowed_seq_file_bytes`] for `--seq`, #7260), several
/// regular files (4 MiB or more between them), or standard input when it is one (#7024). Each file is
/// read on past the length `stat` gives here, to the end it has when the reads get there, as jq reads it
/// (#7446); a `--seq` stream stops at that length, which its prepass vouched for.
pub(super) fn windowed_source(args: &JqCommand, min: u64) -> Option<WindowedSource> {
    let files = get_input_files(args);
    if files.is_empty() {
        let (reader, reread) = windowed_stdin_file(min)?;
        return Some((files, reader, reread));
    }
    if files.len() > 1 {
        let (reader, reread) = windowed_regular_files(&files)?;
        return Some((files, reader, reread));
    }
    let (path, meta) = lone_regular_file(&files, min)?;
    let (file, start, len) = lone_windowed_file(path, &meta)?;
    let reread = window::Reread::new(&file, start, len, path.clone()).ok()?;
    Some((
        files,
        window::WindowedFiles::new(vec![(std::rc::Rc::new(file), len)], window::window_bytes()),
        std::rc::Rc::new(reread),
    ))
}

/// Whether the first of `sources` with a byte holds only the start of the BOM (`EF` or `EF BB`), which
/// the sources after it go on with or end (#7566). One definition for the windowed route's refusal
/// ([`bom_cut_across_files`]) and the tests that compare that route with the one that reads the files
/// whole.
#[cfg(any(unix, test))]
pub(super) fn first_with_bytes_is_a_cut_bom(
    sources: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> bool {
    sources
        .into_iter()
        .find(|source| !source.as_ref().is_empty())
        .is_some_and(|first| crate::cli::front_matter::truncated_bom_len(first.as_ref()) > 0)
}

/// Whether the list `files` opens with a mark cut across files ([`first_with_bytes_is_a_cut_bom`]).
/// The windows skip a mark at the front of the first file with bytes alone, so such a list is left to
/// the route that reads the files whole, which joins the mark across them ([`strip_leading_json_bom`]).
/// A file that will not open or read here is left to that route too.
#[cfg(unix)]
fn bom_cut_across_files(files: &[PathBuf]) -> bool {
    let mut unreadable = false;
    let heads = files.iter().map(|path| {
        std::fs::File::open(path)
            .and_then(|mut file| read_head(&mut file))
            .unwrap_or_else(|_| {
                // patchcov: coverage tolerate reason="untestable: a file judged readable a moment ago that fails to read"
                unreadable = true;
                Vec::new()
                // patchcov: coverage end
            })
    });
    first_with_bytes_is_a_cut_bom(heads) || unreadable
}

/// How many files the several-files route holds open: each is kept by the second read that words a
/// fault, which reads them all again, and a process has only so many descriptors. A process's descriptor
/// table starts at 64 slots and doubling it waits for an RCU grace period (35 ms on the 7950X's Linux, for
/// each doubling) when the process has a thread besides, so a list that took the table past 64 added more
/// than the whole of a 10 MiB run: 32 files and the standard ones stay under it. A longer list is opened a
/// file at a time, by path ([`window::NamedFile`]).
pub(super) const MAX_WINDOWED_FILES: usize = 32;

/// Several regular files, 4 MiB or more between them, read a window at a time as the one stream jq reads
/// them as (#7024). Each is judged as the lone file is ([`regular_file`]), and one that is not or one
/// that does not open leaves the run to the route that reads them whole and reports what it finds. Up to
/// [`MAX_WINDOWED_FILES`] are held open from the start; a longer list is opened to be judged, closed, and
/// opened again when the run reaches each file, which reads what the path names then, as jq does
/// ([`window::NamedFile`]); one that will not open then is reported as jq's reader would.
#[cfg(unix)]
pub(super) fn windowed_regular_files(
    files: &[PathBuf],
) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    if files.len() > MAX_WINDOWED_FILES {
        // Each file is closed once judged, so the descriptors held stay a few.
        let mut named = Vec::with_capacity(files.len());
        judge_regular_files(files, window::min_windowed_file_bytes(), |path, _, _| {
            named.push(std::rc::Rc::new(window::NamedFile::new(path.clone())));
        })?;
        if bom_cut_across_files(files) {
            return None;
        }
        return Some((
            window::WindowedFiles::named(&named, window::window_bytes()),
            std::rc::Rc::new(window::Reread::new_named(&named)),
        ));
    }
    let mut opened = Vec::with_capacity(files.len());
    judge_regular_files(files, window::min_windowed_file_bytes(), |_, file, meta| {
        opened.push((std::rc::Rc::new(file), meta.len()));
    })?;
    if bom_cut_across_files(files) {
        return None;
    }
    let reread = window::Reread::new_many(&opened);
    Some((
        window::WindowedFiles::new(opened, window::window_bytes()),
        std::rc::Rc::new(reread),
    ))
}

#[cfg(not(unix))]
pub(super) fn windowed_regular_files(
    _files: &[PathBuf],
) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    None
}

/// The judgement of several files for a route that reads them a window at a time (#7024), the plain
/// filter's and `-R`'s: each a regular file by `stat`, `min` bytes or more between them, and then, each
/// opened, a regular file that is not the run's standard input or output. Every path is judged by `stat`
/// before any is opened, so a list of small files is turned down without the cost of opening them.
/// `keep` gets each file as it is opened, with its path and `fstat`, in order; `None` for a list that is
/// turned down, part-way included.
pub(super) fn judge_regular_files(
    files: &[PathBuf],
    min: u64,
    mut keep: impl FnMut(&PathBuf, std::fs::File, std::fs::Metadata),
) -> Option<()> {
    let mut total = 0u64;
    for path in files {
        total = total.checked_add(regular_file(path)?.len())?;
    }
    if total < min {
        return None;
    }
    let run = RunFiles::new();
    for path in files {
        let file = std::fs::File::open(path).ok()?;
        // What was opened, not what the path named a moment ago.
        let meta = file.metadata().ok()?;
        if !meta.is_file() || run.names(&meta) {
            return None;
        }
        keep(path, file, meta);
    }
    Some(())
}

/// [`judge_regular_files`] for a list whose files are opened when the run reaches them (`-R`'s past
/// [`MAX_WINDOWED_FILES`], #7024), by `stat` alone: a regular file each, `min` bytes or more between
/// them, none of them a file standard input, output or error is open on. Nothing is opened, so a list of
/// hundreds of files costs the run one system call each beyond what reading them costs. A file that
/// `stat` finds and that will not open (no read permission) is found when the run reaches it, and
/// reported as jq reports it, in jq's words once its reader is past it ([`note_raw_open_failure`]).
pub(super) fn judge_regular_paths(files: &[PathBuf], min: u64) -> Option<()> {
    let run = RunFiles::new();
    let mut total = 0u64;
    for path in files {
        let meta = regular_file(path)?;
        if run.names(&meta) {
            return None;
        }
        total = total.checked_add(meta.len())?;
    }
    (total >= min).then_some(())
}

/// What `path` is if it is a regular file: judged by `stat`, which opens nothing (opening a named pipe
/// pairs with its writer, and a handle dropped on the way to another route would take the writer's bytes
/// with it); not standard input, nor a path that names a descriptor the run already holds (`/dev/stdin`,
/// `/dev/fd/N`), which may share an offset with it. Whether it is one of the run's own descriptors
/// ([`names_stdin`], [`names_output`]) is left to the caller, which asks once it has a reason to open it.
fn regular_file(path: &PathBuf) -> Option<std::fs::Metadata> {
    if window::whole_file_forced() || is_stdin_dash(path) || path.starts_with("/dev/fd/") {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then_some(meta)
}

/// The one regular file of at least `min_len` bytes that `files` names, with its `stat`: the shape
/// every route that reads a file a window at a time takes (#6920, #7023), judged in one place. Not
/// stdin, standard output or error, a pipe or directory, several files or a small file.
/// The path is judged by `stat`, which opens nothing: opening a named pipe pairs with its writer, and
/// a handle dropped on the way to another route would take the writer's bytes with it. A path that
/// names a descriptor the run holds (`/dev/fd/7 7<f`, `/dev/stdin`) is one: the file it opens may
/// share that descriptor's offset (macOS duplicates the descriptor), so its windows are read from
/// where that offset stands ([`lone_windowed_file`]), as jq reads it, and on to the end it has then
/// (#7446), where the route that reads it whole read it before the program ran. A path whose `stat` is
/// the file standard input is open on (Linux's `/dev/stdin`, `/dev/fd/0` and `/proc/self/fd/0`, or the
/// file's own name) is one where a new open of it does not share descriptor 0's offset
/// ([`shares_stdin`], #7698).
pub(super) fn lone_regular_file(
    files: &[PathBuf],
    min_len: u64,
) -> Option<(&PathBuf, std::fs::Metadata)> {
    let [path] = files else {
        return None;
    };
    if window::whole_file_forced() {
        return None;
    }
    let meta = match descriptor_path(path) {
        // Standard output and error, whose `stat` on macOS names the descriptor's own file system and so
        // escapes [`names_output`].
        Some(1 | 2) => return None,
        Some(_) => std::fs::metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_file)?,
        None => regular_file(path)?,
    };
    (meta.len() >= min_len && !shares_stdin(path, &meta) && !names_output(&meta))
        .then_some((path, meta))
}

/// The descriptor a `/dev/fd/N` path names.
fn descriptor_path(path: &Path) -> Option<u32> {
    path.strip_prefix("/dev/fd/").ok()?.to_str()?.parse().ok()
}

/// The lone file [`lone_regular_file`] judged, opened, with where its stream starts and how much of it
/// was there to read then: where the open left its offset, which is its start, or for a path that
/// names a descriptor and shares its offset, where that offset stands (#7446). `None` when the offset
/// is past the length `stat` gave.
fn lone_windowed_file(path: &Path, meta: &std::fs::Metadata) -> Option<(std::fs::File, u64, u64)> {
    use std::io::Seek;
    let mut file = std::fs::File::open(path).ok()?;
    let start = file.stream_position().ok()?;
    let len = meta.len().checked_sub(start)?;
    Some((file, start, len))
}

/// Standard input when it is a regular file of 4 MiB or more left to read (`jq … < file`, #7024),
/// read by a duplicate of descriptor 0 from the offset it is at: the stream is what is left of the file
/// from there, and the fault's second read is by position over the same bytes, which a pipe cannot give.
/// A terminal, a pipe, a device and every standard input [`stdin_to_window`] turns down are left to that
/// route.
#[cfg(unix)]
fn windowed_stdin_file(min: u64) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    let (file, _) = stdin_to_window()?;
    windowed_regular_stdin(file, false, min)
}

/// Whether a failed read says the descriptor was not opened for reading (`EBADF`: `jq . 0>file`). Rust's
/// own standard input reads such a descriptor as empty, which is how the route that reads it whole has
/// always answered, so a windowed route declines it rather than report a failure that route never meets
/// (#7024). `EBADF` is 9 on every Unix.
#[cfg(unix)]
fn not_open_for_reading(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(9)
}

/// Standard input as a windowed route may read it (#7024): a duplicate of descriptor 0, with its `stat`.
/// `None` when something has read it already (its bytes are held for the route that reads them whole,
/// [`STDIN_PUSHBACK`]), or when the run also writes to it (`jq . <> f >&0`): the windows are read a few at
/// a time while the output is written, so its writes would land where the next window is read from, and
/// the whole-file route had read all of it first. Which shapes a route takes, and how much of one, is the
/// route's to judge, through [`regular_stdin_left`] and [`probe_stdin_pipe`]; the plain route, `--seq` and
/// `-R` all start here, so they cannot drift apart on what standard input they may read.
#[cfg(unix)]
fn stdin_to_window() -> Option<(std::fs::File, std::fs::Metadata)> {
    use std::os::fd::AsFd;
    if window::whole_file_forced() || STDIN_PUSHBACK.with(|slot| slot.borrow().is_some()) {
        return None;
    }
    let file = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    let meta = file.metadata().ok()?;
    (!names_output(&meta)).then_some((file, meta))
}

/// Where a regular file on standard input stands, and how much of it is left from there, when that is
/// `min` bytes or more and the descriptor can be read (a one-byte read by position, which moves nothing,
/// finds one opened only for writing, [`not_open_for_reading`]); `None` for anything else.
#[cfg(unix)]
pub(super) fn regular_stdin_left(
    file: &mut std::fs::File,
    meta: &std::fs::Metadata,
    min: u64,
) -> Option<(u64, u64)> {
    use std::io::Seek;
    use std::os::unix::fs::FileExt;
    if !meta.is_file() {
        return None;
    }
    let start = file.stream_position().ok()?;
    super::stdin_offset::note_origin(start);
    let len = meta.len().checked_sub(start)?;
    let unreadable = file
        .read_at(&mut [0u8], start)
        .is_err_and(|error| not_open_for_reading(&error));
    (len >= min && !unreadable).then_some((start, len))
}

/// The front of a pipe on standard input, read to learn whether it holds `min` bytes, since its length is
/// not known: the bytes when it does. A pipe that ends sooner hands what it held, and the failure if a
/// read failed, to the route that reads it whole ([`STDIN_PUSHBACK`], [`STDIN_PUSHBACK_ERROR`]), as if
/// that route had read them itself, and this returns `None`. A probe that reads all `min` bytes cannot have
/// failed, since its reads stop at the limit. A descriptor not opened for reading reads as empty, as Rust's
/// standard input reads it ([`not_open_for_reading`]).
#[cfg(unix)]
pub(super) fn probe_stdin_pipe(file: &std::fs::File, min: u64) -> Option<Vec<u8>> {
    probe_pipe(file, min, None)
}

/// [`probe_stdin_pipe`] over standard input (`named` is `None`) or over a pipe named on the command line
/// (#7478), whose short front goes to [`hand_back_short_pipe`].
#[cfg(unix)]
fn probe_pipe(file: &std::fs::File, min: u64, named: Option<&PathBuf>) -> Option<Vec<u8>> {
    // The probe's whole size at once, so that its bytes are not grown and copied on the way.
    let mut front = Vec::with_capacity(usize::try_from(min).unwrap_or(0));
    let error = Read::take(file, min)
        .read_to_end(&mut front)
        .err()
        .filter(|error| !not_open_for_reading(error));
    if (front.len() as u64) < min {
        hand_back_short_pipe(named, front, error);
        return None;
    }
    Some(front)
}

/// What a probe read of a pipe that ended before a windowed route would take it, handed to the route that
/// reads it whole as if that route had read it itself: standard input's through [`STDIN_PUSHBACK`] (and
/// the failure of a read through [`STDIN_PUSHBACK_ERROR`]), a pipe named on the command line's (#7478)
/// through [`NAMED_PUSHBACK`], which that route takes for the same list of files: such a pipe gives its
/// bytes once, and opening it again waits for a writer that has gone.
#[cfg(unix)]
fn hand_back_short_pipe(named: Option<&PathBuf>, bytes: Vec<u8>, error: Option<std::io::Error>) {
    match named {
        None => {
            STDIN_PUSHBACK_ERROR.with(|slot| *slot.borrow_mut() = error);
            STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(bytes));
            // #7741: the probe met the end (or a failure), which a terminal gives once per `^D`; a
            // route that reads on after the bytes handed back reads no more, as jq's stdio does not.
            super::stdin_offset::note_end_of_file();
        }
        // A read of a named pipe that fails after it opened leaves what it read as the pipe's bytes.
        Some(path) => NAMED_PUSHBACK.with(|slot| {
            let files = vec![path.clone()];
            *slot.borrow_mut() = Some((files.clone(), (files, vec![bytes], Vec::new())));
        }),
    }
}

/// A lone input named on the command line that gives its bytes once (#7478): a FIFO or a socket by its
/// path (`mkfifo`, `<(cmd)`), since #7737 a device (`/dev/urandom`, a terminal, a serial line), or
/// `/dev/stdin` or `/dev/fd/N` naming one ([`read_as_stream`]); judged by `stat`, which opens nothing.
/// `-` is standard input, which each route reads as it reads an unnamed one.
#[cfg(unix)]
fn named_pipe(files: &[PathBuf]) -> Option<&PathBuf> {
    let [path] = files else {
        return None;
    };
    if window::whole_file_forced() || is_stdin_dash(path) {
        return None;
    }
    let kind = std::fs::metadata(path).ok()?.file_type();
    read_as_stream(kind).then_some(path)
}

/// Whether a source of type `kind` is read as a stream, the way a pipe on standard input is: anything
/// but a regular file or a directory. A pipe, a FIFO and a socket (#7478) give their bytes once; so does
/// a character device (#7737: a terminal, `/dev/urandom`, a serial line), which may also never end, and
/// which jq reads a line at a time as it reads a pipe. A block device can be read again, but has no
/// length `stat` gives, so it is read as a stream too rather than whole. A directory keeps the routes
/// that report it. One definition for every route that tells a stream from a file (the windowed gates
/// for standard input and for a lone named source, the lazy start, and `--stream`'s probe), so none can
/// judge a source apart from the others.
pub(super) fn read_as_stream(kind: std::fs::FileType) -> bool {
    !kind.is_file() && !kind.is_dir()
}

/// [`probe_stdin_pipe`] a block at a time (#7260): the probe's bytes as blocks of `block` bytes each,
/// in order, so the windows of the plain route free each once it is run, where one buffer of the
/// probe was held until the last of it was. A pipe that ends sooner is handed on as
/// [`probe_stdin_pipe`] hands it on, its blocks joined: the first has room past a block for the rest of
/// a short one (a stream of a little more than a block, as 1 MB is, is not copied), and room for the
/// bytes a window keeps in front of each (a line).
#[cfg(unix)]
pub(super) fn probe_stdin_pipe_blocks(
    file: &std::fs::File,
    min: u64,
    block: usize,
) -> Option<std::collections::VecDeque<Vec<u8>>> {
    probe_pipe_blocks(file, min, block, None)
}

/// [`probe_stdin_pipe_blocks`] over standard input (`named` is `None`) or a pipe named on the command
/// line (#7478), whose short front goes to [`hand_back_short_pipe`].
#[cfg(unix)]
fn probe_pipe_blocks(
    file: &std::fs::File,
    min: u64,
    block: usize,
    named: Option<&PathBuf>,
) -> Option<std::collections::VecDeque<Vec<u8>>> {
    const ROOM: usize = 64 << 10;
    let block = block.max(1);
    let mut blocks = std::collections::VecDeque::new();
    let mut total = 0u64;
    let mut error = None;
    while total < min {
        let want = usize::try_from(min - total).map_or(block, |left| left.min(block));
        let mut bytes = Vec::with_capacity(want + ROOM);
        error = Read::take(file, want as u64)
            .read_to_end(&mut bytes)
            .err()
            .filter(|error| !not_open_for_reading(error));
        total += bytes.len() as u64;
        let short = bytes.len() < want;
        blocks.push_back(bytes);
        if short || error.is_some() {
            break;
        }
    }
    if total < min {
        let mut whole = blocks.pop_front().unwrap_or_default();
        for bytes in blocks {
            whole.extend_from_slice(&bytes);
        }
        hand_back_short_pipe(named, whole, error);
        return None;
    }
    Some(blocks)
}

/// [`windowed_stdin_file`] over a handle on descriptor 0 (its half that does not read the process's own
/// descriptors): `None` for anything but a regular file with 4 MiB or more left from the offset the handle
/// is at ([`regular_stdin_left`]), or one the run also writes to.
#[cfg(unix)]
pub(super) fn windowed_regular_stdin(
    mut file: std::fs::File,
    shares_output: bool,
    min: u64,
) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    if shares_output {
        return None;
    }
    let meta = file.metadata().ok()?;
    let (start, len) = regular_stdin_left(&mut file, &meta, min)?;
    let reread = window::Reread::new(&file, start, len, PathBuf::new()).ok()?;
    Some((
        window::WindowedFiles::new(vec![(std::rc::Rc::new(file), len)], window::window_bytes()),
        std::rc::Rc::new(reread),
    ))
}

#[cfg(not(unix))]
fn windowed_stdin_file(_min: u64) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    None
}

/// Standard input when it is a pipe (or a socket) that holds two windows or more (#7024; four until
/// #7260, [`window::min_windowed_pipe_bytes`]), read a window at a time. Its length is not known, so
/// the first two windows are read to find out: a pipe that ends sooner hands
/// what it held to the route that reads it whole ([`STDIN_PUSHBACK`]), as if it had read it itself. It
/// cannot be read again for a fault's wording, so its windows are certified as they are read and the
/// first fault is kept ([`window::WindowedFile::from_pipe`]). Since #7737 a device is read so too
/// ([`read_as_stream`]): `/dev/urandom` never ends, and a terminal that streams lines may not, where the
/// route that reads it whole never got to the program. A terminal typed into ends at its `^D` before it
/// holds two windows, and is handed on whole as before. Every standard input [`stdin_to_window`] turns
/// down is left to that route.
#[cfg(unix)]
fn windowed_stdin_pipe() -> Option<WindowedSource> {
    let (file, meta) = stdin_to_window()?;
    if !read_as_stream(meta.file_type()) {
        return None;
    }
    windowed_pipe(file, window::min_windowed_pipe_bytes())
}

/// [`windowed_stdin_pipe`] over a pipe it has judged, which is windowed once it holds `min` bytes
/// ([`probe_stdin_pipe`]). A read that fails past the probe is the stream's end, reported after the
/// documents before it as on a regular file.
#[cfg(unix)]
pub(super) fn windowed_pipe(file: std::fs::File, min: u64) -> Option<WindowedSource> {
    windowed_pipe_named(file, min, None)
}

/// [`windowed_pipe`] over standard input (`named` is `None`) or a pipe named on the command line
/// (#7478), which is the run's file list then, so its documents and faults name it.
#[cfg(unix)]
fn windowed_pipe_named(
    file: std::fs::File,
    min: u64,
    named: Option<&PathBuf>,
) -> Option<WindowedSource> {
    let blocks = probe_pipe_blocks(&file, min, window::window_bytes(), named)?;
    let seen = window::SeenFault::default();
    let reader = window::WindowedFiles::pipe(
        std::rc::Rc::new(file),
        blocks,
        window::window_bytes(),
        seen.clone(),
    );
    Some((
        named.cloned().into_iter().collect(),
        reader,
        std::rc::Rc::new(window::Reread::seen(seen)),
    ))
}

/// The plain route's read of a lone input named on the command line that gives its bytes once (#7478):
/// `-` is read as standard input is ([`windowed_stdin_pipe`]), named `<stdin>`; a FIFO or socket by its
/// path ([`named_pipe`]) is opened (which waits for its writer, as jq's open does) and read as a pipe on
/// standard input is, a window at a time once it holds two, so `halt` or `first(.), halt` over a producer
/// that never ends its stream ends at once, as jq does; the route that reads it whole read it to its end
/// first. A pipe that ends sooner hands its bytes to that route ([`hand_back_short_pipe`]).
#[cfg(unix)]
fn windowed_named_pipe(files: &[PathBuf]) -> Option<WindowedSource> {
    if let [path] = files {
        if is_stdin_dash(path) {
            let (_, reader, reread) = windowed_stdin_pipe()?;
            return Some((files.to_vec(), reader, reread));
        }
    }
    let path = named_pipe(files)?;
    let file = std::fs::File::open(path).ok()?;
    windowed_pipe_named(file, window::min_windowed_pipe_bytes(), Some(path))
}

#[cfg(not(unix))]
fn windowed_stdin_pipe() -> Option<WindowedSource> {
    None
}

#[cfg(not(unix))]
fn windowed_named_pipe(_files: &[PathBuf]) -> Option<WindowedSource> {
    None
}

/// A pipe (or a socket) on standard input that holds two windows or more of a `--seq` stream (#7164;
/// four until #7260, [`window::min_windowed_pipe_bytes`]), read a window at a time while its records are
/// RFC 7464's own framing ([`window::WindowedFiles::seq_pipe`]), each RS read as a space as
/// [`windowed_seq_file`] reads a regular file. Its length is not known, so the first two windows are
/// read to learn it, and a pipe that ends sooner is the whole-stream route's
/// ([`probe_stdin_pipe_blocks`]). The rest of a stream that turns out not to be plain is handed to that route
/// once the windows before it are out ([`hand_on_seq_pipe_tail`]), so there is no fault to word here.
/// A device on standard input is read so too since #7737 ([`read_as_stream`]).
#[cfg(unix)]
fn windowed_seq_pipe() -> Option<WindowedSource> {
    let (file, meta) = stdin_to_window()?;
    if !read_as_stream(meta.file_type()) {
        return None;
    }
    let blocks = probe_stdin_pipe_blocks(
        &file,
        window::min_windowed_pipe_bytes(),
        window::window_bytes(),
    )?;
    let slot = window::SeqTailSlot::default();
    SEQ_PIPE_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
    Some((
        Vec::new(),
        window::WindowedFiles::seq_pipe_blocks(
            std::rc::Rc::new(file),
            blocks,
            window::window_bytes(),
            slot,
        ),
        std::rc::Rc::new(window::Reread::seen(window::SeenFault::default())),
    ))
}

#[cfg(not(unix))]
fn windowed_seq_pipe() -> Option<WindowedSource> {
    None
}

thread_local! {
    /// Where the `--seq` pipe the run reads a window at a time leaves the rest of its stream (#7164).
    pub(super) static SEQ_PIPE_TAIL: RefCell<Option<window::SeqTailSlot>> = const { RefCell::new(None) };
    /// Where the `--seq` list of files opened by path that the run reads a window at a time says it
    /// stopped (#7221).
    pub(super) static SEQ_FILES_TAIL: RefCell<Option<window::SeqFilesTailSlot>> = const { RefCell::new(None) };
}

/// Hands the files of a `--seq` list from the first that was not plain records (#7221) to the route
/// that reads files whole, as the files it reads ([`NAMED_PUSHBACK`]); `true` when the windows stopped
/// at one.
///
/// jq's reader stands after the records already run as it stands after an RS and that many line
/// breaks, with nothing pending (see [`crate::cli::jq_seq_reader::resumed_stream`]), so a source of those
/// bytes goes first, named as the file before: a parse error's line counts every line of the stream,
/// and a byte-order mark is skipped only at its front, as in jq. It is a source of its own because the
/// line a runtime error names (`(at <file>:N)`) counts from its file's start. The files from the one that stopped the windows
/// are read again by path, as the run that reaches them reads them; one that will not open now is
/// reported by that route, past the files before it. `past_open_failure` is a run that met a file that
/// did not open, which jq's main loop ends after the next value: the tail's first.
pub(super) fn hand_on_seq_files_tail(args: &JqCommand, past_open_failure: bool) -> bool {
    let Some(tail) = SEQ_FILES_TAIL
        .with(|slot| slot.borrow_mut().take())
        .and_then(|slot| slot.borrow_mut().take())
    else {
        return false;
    };
    crate::cli::jq_seq_reader::seed_token_byte(tail.token_byte);
    let named = get_input_files(args);
    let (mut files, mut raws) = (Vec::new(), Vec::new());
    if tail.lines > 0 {
        files.push(named[tail.index - 1].clone());
        raws.push(crate::cli::jq_seq_reader::resumed_stream(
            tail.lines,
            Vec::new(),
        ));
    }
    let front = files.len();
    // #7341: a file a gate of its own read up to a stretch it could not carry on after goes as the rest
    // of it, from that stretch, behind the front that resumes jq's reader after its lines before it; the
    // files after it are read by path.
    let mut failures = Vec::new();
    let from = match tail.front {
        Some(rest) => {
            let path = &named[tail.index];
            // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
            if let Some(error) = &rest.error {
                let last = tail.index + 1 == named.len();
                failures.push((front + 1, InputFileOpenError::from_io(path, error, last)));
            }
            // patchcov: coverage end
            files.push(path.clone());
            raws.push(rest.stream);
            tail.index + 1
        }
        None => tail.index,
    };
    let at = files.len();
    let (rest, rest_raws, rest_failures) = read_input_files(&named[from..], false, false);
    files.extend(rest);
    raws.extend(rest_raws);
    failures.extend(
        rest_failures
            .into_iter()
            .map(|(at_file, failure)| (at_file + at, failure)),
    );
    if past_open_failure {
        FIRST_OPEN_FAILURE_AT.with(|first| first.set(Some(front)));
    }
    NAMED_PUSHBACK.with(|slot| *slot.borrow_mut() = Some((named, (files, raws, failures))));
    true
}

/// Hands the rest of a `--seq` pipe whose windows ended at a record that is not plain (#7164) to the
/// route that reads standard input whole, as the bytes it reads ([`STDIN_PUSHBACK`]), where jq's reader
/// would stand after the records already run ([`crate::cli::jq_seq_reader::resumed_stream`]); `true` when
/// there was one.
///
/// #7262: the same for a lone named file read so ([`gated_seq_source`]), whose bytes go to that route as the
/// file's ([`NAMED_PUSHBACK`]): the line a runtime error names counts from the file's start, which the
/// resumed stream's line breaks keep, and a parse error's counts every line of the stream, which is the
/// file. A read that failed part way is reported after the bytes read before it, as a file that failed.
pub(super) fn hand_on_seq_pipe_tail(args: &JqCommand) -> bool {
    let Some(tail) = SEQ_PIPE_TAIL
        .with(|slot| slot.borrow_mut().take())
        .and_then(|slot| slot.borrow_mut().take())
    else {
        return false;
    };
    crate::cli::jq_seq_reader::seed_token_byte(tail.token_byte);
    crate::cli::jq_seq_reader::seed_line_base(tail.line_base);
    let stream = tail.stream;
    let named = get_input_files(args);
    if let [path] = named.as_slice() {
        let failures = tail
            .error
            .map(|error| (1, InputFileOpenError::from_io(path, &error, true)))
            .into_iter()
            .collect();
        NAMED_PUSHBACK.with(|slot| {
            *slot.borrow_mut() = Some((named.clone(), (named.clone(), vec![stream], failures)));
        });
        return true;
    }
    STDIN_PUSHBACK_ERROR.with(|slot| *slot.borrow_mut() = tail.error);
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(stream));
    true
}

/// Report every failure in `failures`, and note that the run must now exit 2.
pub(super) fn report_open_failures(
    failures: &[(usize, InputFileOpenError)],
    open_failed: &mut bool,
) {
    for (_, e) in failures {
        report_unopenable_input(e, open_failed);
    }
}
