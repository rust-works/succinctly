//! How the lazy route starts: what it reads of the first source, and when it declines.

use super::*;

/// Documents of one source of a clean JSON stream that a program reading `input`/`inputs` converts
/// when they are read, not up front (#5661): the text and each document's byte range in it. A
/// stream of several files is one of these per file, in order (#5857).
pub(super) struct LazyJsonInputs {
    pub(super) text: std::rc::Rc<String>,
    pub(super) spans: Vec<(usize, usize)>,
    /// The source tag of every document.
    pub(super) source: u32,
    /// The source's [`Seam`], which its line counting starts from.
    pub(super) seam: Seam,
    /// What the producer needs to scan the rest of the text when it has read `spans`; `None` when
    /// they are all of it (#5856).
    pub(super) more: Option<LazyMore>,
    /// Where the file starts in jq's input (#5497): the stream's start for the first source, and
    /// counted for each later one when the producer moves on to it (#6455).
    pub(super) file_start: (usize, usize),
    /// The stream ends in this source's last byte: it is the last file and no file after it failed
    /// to open (#6004). Read by the eager reader a later source's fault hands the stream to.
    pub(super) ends_stream: bool,
    /// The stream's files were stitched before the route took them (#6455): a source's text and
    /// seam are as the eager loop reads them, and nothing is stitched again.
    pub(super) stitched: bool,
    /// The text a source read a window at a time has dropped from the front of `text` (#7023): nothing
    /// for a source whose text is whole. Kept past the scan's end, which is where the next of several
    /// files starts in jq's input (#7024).
    pub(super) dropped: DroppedText,
    /// The bytes jq read, where the text is a substitution of them (#5964): a fault tail is read over
    /// them, and the line of each document counts jq's reads in them (#7934). Kept for a source whose
    /// scan is done too, which is one chunk (`LAZY_CHUNK_FIRST_BYTES`) at most.
    pub(super) lossy: Option<LossySource>,
}

/// A lazy stream whose scan is not finished (#5856): the producer scans the next chunk of `text`
/// when it has read the documents of the last, and hands a fault to the eager reader as
/// [`get_inputs`] does for one it finds up front.
pub(super) struct LazyMore {
    /// Where the next chunk starts: the end of the last document scanned.
    pub(super) scanned_to: usize,
    /// How many chunks have been scanned, which sizes the next.
    pub(super) chunks: usize,
    /// The seams the end of a stream that turned malformed is read with: the lone source's, or the
    /// last source's of several (#6450).
    pub(super) seams: Vec<Seam>,
    /// The tag of the last source, which the end of the stream names.
    pub(super) last_source: u32,
    /// The last document of a chunk already read, which is all the end of the stream is read off:
    /// its first byte, and where it ends in the text. (Not its start: a window drops text before a
    /// document that starts on an earlier line is over, #7023.)
    pub(super) last_span: Option<(u8, usize)>,
    /// The end of the stream where [`get_inputs`] recorded it before the scan, for a stream that is
    /// not UTF-8 (the one case whose seam the substitution moves); else it is read off the spans
    /// when the scan reaches the end.
    pub(super) recorded_tail: Option<EofTail>,
    /// The source's bytes after the text, not read yet: a lone source starts on the front of it
    /// (#6451), each of several files read a window at a time on none of it (#7024), and the rest is
    /// read when the scan gets past that ([`read_lazy_rest`]).
    pub(super) rest: Option<LazyRest>,
    /// A fault the scan meets is read by jq's reader model, which hands back to the scan at the next
    /// sync point ([`lazy_fault_by_model`], #7987 step 7b): a source read a window at a time, or one
    /// the materializing route read whole. Elsewhere the eager reader reads the rest of the stream.
    pub(super) model: bool,
    /// With `model`: the byte after the last newline among the documents handed out that none of them
    /// holds, a sync point the model can be entered at when a fault comes before any newline after them.
    pub(super) sync_before: Option<usize>,
}

/// The text a source read in windows has dropped from the front of `LazyJsonInputs::text`
/// (#7023). A window starts at a line start, so the two counts are all the dropped text is to
/// anything that reads the text from its front: the lines before it, and where it is in jq's input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DroppedText {
    /// How many bytes came before the window.
    pub(super) bytes: usize,
    /// How many line breaks came before the window.
    pub(super) newlines: usize,
    /// How many line breaks were in the bytes an earlier file's cut document moved onto the front of
    /// the text (#7480), all of which go with the first window dropped: they are not the file's lines,
    /// but they are in jq's input ahead of the window.
    pub(super) moved_newlines: usize,
    /// How many of the file's own bytes, as read, came before the window: `bytes` less the moved
    /// bytes, counted over the bytes jq read where the text is a substitution of them (#7987 step 7b:
    /// the reader model names a file's own offsets as read).
    pub(super) own_read: usize,
}

impl DroppedText {
    /// Where the window starts in jq's input, given where the file does (#5497): at a line start.
    pub(super) fn window_start(self, file_start: (usize, usize)) -> (usize, usize) {
        if self.bytes == 0 {
            file_start
        } else {
            (file_start.0 + self.moved_newlines + self.newlines, 0)
        }
    }

    /// `tail` with the line breaks of the dropped text added: the end of the stream counts them.
    pub(super) fn count_in(self, tail: EofTail) -> EofTail {
        EofTail {
            newlines: tail.newlines.saturating_add(self.newlines as u64),
            ..tail
        }
    }
}

/// What is left to read of a lone source the lazy route started on the front of (#6451), or of one of
/// several files (#7024): a window at a time (#7023), with the bytes read after the front's last whole
/// character carried on.
pub(super) struct LazyRest {
    pub(super) windows: window::LineWindows,
}

/// How much of a lone source [`lone_lazy_start`] reads before the program starts: room for the
/// documents of the first chunks and the one that ends them. A source shorter than this is read whole
/// instead, so it is not derived from [`LAZY_CHUNK_FIRST_BYTES`]: shrinking the first chunk (#7264)
/// leaves unchanged which files *try* the lazy start (those longer than this). It does not leave
/// unchanged which of them take it: that is decided on the first chunk, 4 KiB where it was 64 KiB, so
/// a stream with a fault, or invalid UTF-8, further in than the first chunk now goes lazy and meets
/// the fault in a later chunk or window, where it used to be read whole by the eager route. The
/// answers are the same (the lazy route hands a fault to the eager reader from where it is).
pub(super) const LAZY_PREFIX_BYTES: usize = 256 * 1024;

/// How much of a file longer than [`LAZY_PREFIX_BYTES`] [`lone_lazy_start`] reads first: room for the
/// first chunk's documents ([`LAZY_CHUNK_FIRST_BYTES`]) and the one that ends it, when they are not
/// a document of a few KiB; it reads on to the prefix when the first chunk does not fit (#7264).
pub(super) const LAZY_START_BYTES: usize = 4 * LAZY_CHUNK_FIRST_BYTES;

const _: () = assert!(LAZY_START_BYTES <= LAZY_PREFIX_BYTES);

#[cfg(test)]
thread_local! {
    /// Test-only: [`LAZY_PREFIX_BYTES`] in its place, so a short stream starts on a prefix.
    pub(super) static LAZY_PREFIX_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only: how many runs [`get_inputs`] started on the front of a lone source.
    pub(super) static LONE_FRONT_STARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: the bytes [`lone_lazy_start`] had read when its first chunk was in them (#7264).
    pub(super) static LONE_START_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: the windows [`read_lazy_window`] read onto the text, and the ones it read into a
    /// buffer of their own because something else held the text (#7264).
    pub(super) static LAZY_WINDOWS_ONTO_TEXT: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub(super) fn lazy_prefix_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = LAZY_PREFIX_OVERRIDE.with(std::cell::Cell::get) {
        return bytes;
    }
    LAZY_PREFIX_BYTES
}

/// Whether a run reads its one source the way the lazy route's lone source is read (#5661, #5856),
/// so [`get_inputs`] can start it on the front of the source (#6451): a program that reads
/// `input`/`inputs` (`track_eof`), over plain JSON documents, one file or stdin, nothing that
/// needs the whole text first. Every condition is one the lone source's branch of [`get_inputs`]
/// takes the stream on; `lone_lazy_read_is_the_lone_source_route_6451` checks the two agree.
/// A lone `-`, and a lone pipe named by its path, are read as standard input is (#7478).
pub(super) fn lone_lazy_read(args: &JqCommand, track_eof: bool, files: &[PathBuf]) -> bool {
    lazy_read_flags(args, track_eof) && files.len() <= 1
}

/// The flags of a run whose documents the lazy route reads as the program asks for them: a program
/// that reads `input`/`inputs` (`track_eof`) over plain JSON documents, nothing that needs the whole
/// text first. One definition for the lone source ([`lone_lazy_read`]) and several files read a window
/// at a time ([`several_lazy_windowed_files`]).
pub(super) fn lazy_read_flags(args: &JqCommand, track_eof: bool) -> bool {
    track_eof
        && !args.slurp
        && !args.stream
        && !args.stream_errors
        && !args.seq
        && !args.raw_input
        && args.input_dsv.is_none()
        && !args.validate
        && !lazy_route_forced_off()
}

/// Several regular files a program reading `input`/`inputs` reads a window at a time (#7024), each a
/// lazy source of its own read in turn, as the lone source past its front is (#7023); or `None` for a
/// run that reads them whole: a flag [`lazy_read_flags`] turns down, a path that is not a regular file
/// (judged as the plain route judges them), less than 4 MiB between them, a file that is not UTF-8, no
/// file with a document, or a first file with one that the route that reads them whole stitches onto
/// the next before it takes them ([`first_document_file_is_lazy`]).
/// Up to [`MAX_WINDOWED_FILES`] files are held open from the start; a longer list is opened a file at a
/// time ([`several_lazy_windowed_files_by_path`], #7197).
///
/// Every file is checked to be UTF-8 here, a block at a time, as the route that reads them whole
/// checks each before it takes them lazily: a file that is not is read as jq's substitution of its
/// bytes, which the reader that takes over at a fault does only for files read whole. The first file
/// with a byte is read past its BOM, which jq skips. Each file is left where its stream starts and is
/// read to its end as it stands when the run gets there (a `/proc` file, whose `stat` size is 0, and a
/// file a writer appends to meanwhile included), as jq reads it and as a longer list does (#7217).
pub(super) fn several_lazy_windowed_files(
    args: &JqCommand,
    track_eof: bool,
    files: &[PathBuf],
) -> Option<Vec<(window::LineWindows, usize)>> {
    if files.len() < 2 || !lazy_read_flags(args, track_eof) {
        return None;
    }
    if files.len() > MAX_WINDOWED_FILES {
        return several_lazy_windowed_files_by_path(files);
    }
    let mut opened = Vec::with_capacity(files.len());
    judge_regular_files(files, raw_window_min_bytes(), |_, file, _| {
        opened.push(file);
    })?;
    // Each file, where its stream starts, and whether it is white space alone.
    let mut sources = Vec::with_capacity(opened.len());
    let mut before_first_byte = true;
    for mut file in opened {
        let (start, blank) = windowed_file_start(&mut file, &mut before_first_byte)?;
        sources.push((file, start, blank));
    }
    let first = sources.iter().position(|&(.., blank)| !blank)?;
    let count = sources.len();
    let (file, start, _) = &mut sources[first];
    if !first_document_file_is_lazy(file, *start, first, count)? {
        return None;
    }
    Some(
        sources
            .into_iter()
            .map(|(file, start, _)| {
                // No length: the file is read to the end it has when the reads get there.
                let windows =
                    window::LineWindows::new(Box::new(file), None, lazy_window_bytes(), Vec::new());
                // The start past a BOM is the mark jq's first read held (#7569).
                (windows, usize::try_from(start).unwrap_or(0))
            })
            .collect(),
    )
}

/// Where the stream starts in one of several files read a window at a time, and whether it is white
/// space alone; or `None` for a file that is not UTF-8 or will not read. The first file with a byte
/// (`before_first_byte` says no file before it had one, and is updated) starts past a BOM, which jq
/// skips. One definition for the list held open ([`several_lazy_windowed_files`]) and the list opened a
/// file at a time ([`several_lazy_windowed_files_by_path`]), so the two cannot judge a file apart.
fn windowed_file_start(
    file: &mut std::fs::File,
    before_first_byte: &mut bool,
) -> Option<(u64, bool)> {
    let start = if *before_first_byte {
        let mut head = Vec::with_capacity(3);
        (&*file).take(3).read_to_end(&mut head).ok()?;
        *before_first_byte = head.is_empty();
        // A file that is only the start of the mark, which the files after it go on with (#7566), is
        // not UTF-8 on its own, so the check below leaves the list to the route that joins it.
        crate::cli::front_matter::leading_bom_len(&head) as u64
    } else {
        0
    };
    let text = check_file_text(file, start)?;
    text.utf8.then_some((start, text.blank))
}

/// [`several_lazy_windowed_files`] for a list past [`MAX_WINDOWED_FILES`] (#7197): the files are judged
/// by `stat` ([`judge_regular_paths`]) and each is opened, checked to be UTF-8 and closed in turn, so
/// the list holds one descriptor, and each file's windows read through [`window::OpenWhenRead`], which
/// opens the path when the run first reads it, as jq does. A file that will not open then reads as no
/// bytes and is noted for the read hook ([`note_raw_open_failure`]), as for `-R`.
fn several_lazy_windowed_files_by_path(
    files: &[PathBuf],
) -> Option<Vec<(window::LineWindows, usize)>> {
    judge_regular_paths(files, raw_window_min_bytes())?;
    let count = files.len();
    let mut sources = Vec::with_capacity(count);
    let mut before_first_byte = true;
    let mut first: Option<usize> = None;
    for (at, path) in files.iter().enumerate() {
        let mut file = std::fs::File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let (start, blank) = windowed_file_start(&mut file, &mut before_first_byte)?;
        if first.is_none() && !blank {
            first = Some(at);
            if !first_document_file_is_lazy(&mut file, start, at, count)? {
                return None;
            }
        }
        sources.push((path, start, at));
    }
    first?;
    // Each file is opened when the run reaches it, so a failure to open is found by a read
    // ([`note_raw_open_failure`]).
    RAW_OPEN_FAILURES_POSSIBLE.with(|possible| possible.set(true));
    Some(
        sources
            .into_iter()
            .map(|(path, start, at)| {
                // No length: the file is read to its end as it stands when the run gets to it, as jq's
                // reader reads it, where the length a `stat` gave now may be another file's.
                let reader =
                    window::OpenWhenRead::new(path.clone(), at, at + 1 == count).starting_at(start);
                // The start past a BOM is the mark jq's first read held (#7569).
                let lead = usize::try_from(start).unwrap_or(0);
                let windows = window::LineWindows::new(
                    Box::new(reader),
                    None,
                    lazy_window_bytes(),
                    Vec::new(),
                );
                (windows, lead)
            })
            .collect(),
    )
}

/// Whether the first of `count` files with a document, at `pos` and read from `start`, starts the way
/// the route that reads the files whole takes them lazily without stitching them first
/// ([`lazy_json_sources`]): its first chunk clean, and, when that chunk is all of it, not ending in a
/// number or literal the next file could go on with. That route stitches such a file onto the next
/// and goes on lazily over all of them, so the windowed route turns it down. (Since #7480 the windowed
/// route would carry such a file's end onto the next as it carries a later file's; the gate keeps the
/// choice between the two routes where it was.) A file the front
/// ([`lazy_prefix_bytes`]) holds whole is asked of [`lazy_json_sources`] itself; a longer one is taken
/// only when the front's first chunk has more after it, which the whole text's would then too.
///
/// A first chunk the front ends inside (a first document longer than the front, #7447) is read on for,
/// twice as far each time, while more text may end it, as the lone source's start reads on
/// ([`lone_lazy_start`]): turning the files down there read every file whole.
fn first_document_file_is_lazy(
    file: &mut std::fs::File,
    start: u64,
    pos: usize,
    count: usize,
) -> Option<bool> {
    use std::io::{Seek, SeekFrom};
    let mut front = lazy_prefix_bytes();
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    let lazy = loop {
        (&*file)
            .take((front + 1 - bytes.len()) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() <= front {
            // Every file was checked to be UTF-8.
            let text = String::from_utf8(bytes).ok()?;
            // Only the first file with a document is scanned: the others stand in.
            let mut probe: Vec<(Option<usize>, String)> = (0..count)
                .map(|at| (None, if at < pos { "" } else { "0" }.to_string()))
                .collect();
            probe[pos].1 = text;
            break matches!(lazy_json_sources(&probe, None), SeveralStart::Lazy(..));
        }
        // Up to the last whole character: the front may end inside one.
        let valid = std::str::from_utf8(&bytes[..front]).map_or_else(|e| e.valid_up_to(), str::len);
        let text = std::str::from_utf8(&bytes[..valid]).ok()?;
        let chunk = lazy_json_scan_chunk(text, 0, lazy_chunk_budget(0));
        match chunk.end {
            ChunkEnd::More => break true,
            ChunkEnd::Fault if !chunk.open_tail => break false,
            // More text may end the first chunk: the text ends inside a container or string, or
            // with its documents.
            _ => front = front.saturating_mul(2),
        }
    };
    file.seek(SeekFrom::Start(start)).ok()?;
    Some(lazy)
}

#[cfg(test)]
thread_local! {
    /// Test-only: how many runs [`get_inputs`] read as several files a window at a time.
    pub(super) static SEVERAL_WINDOWED_STARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: how many times [`hand_off_later_sources`] gave the rest of a stream to the eager reader.
    pub(super) static HAND_OFFS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: how many faults in a source with no file after it jq's reader model declined, leaving
    /// them to the eager reader ([`lazy_scan_on`]; a lone stream's are not counted).
    pub(super) static LAST_SOURCE_DECLINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: total bytes of `segment` passed to the prefix parse and splitter in [`read_json_tail`] (#8399).
    pub(super) static READ_JSON_TAIL_SEGMENT_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How much of a file [`check_file_text`] reads at a time.
pub(super) const UTF8_CHECK_BLOCK_BYTES: usize = 1 << 20;

/// What [`check_file_text`] found in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileText {
    /// The bytes are UTF-8.
    pub(super) utf8: bool,
    /// Every byte is JSON white space (or there is none): the file holds no document.
    pub(super) blank: bool,
}

/// What `file` holds from byte `start` on, read a block at a time (a character a block ends in is
/// carried to the next), with the file left at `start` when it is UTF-8; `None` when it cannot be read.
pub(super) fn check_file_text(file: &mut std::fs::File, start: u64) -> Option<FileText> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut block = vec![0u8; UTF8_CHECK_BLOCK_BYTES];
    // The bytes of a character the last block ended inside, moved to the front.
    let mut carried = 0;
    let mut blank = true;
    loop {
        let read = match file.read(&mut block[carried..]) {
            Ok(read) => read,
            // patchcov: coverage tolerate-line reason="untestable: a signal that interrupts a read"
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // patchcov: coverage tolerate-line reason="untestable: a read that fails after the file opened"
            Err(_) => return None,
        };
        if read == 0 {
            break;
        }
        let filled = carried + read;
        blank = blank
            && block[carried..filled]
                .iter()
                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
        carried = match std::str::from_utf8(&block[..filled]) {
            Ok(_) => 0,
            Err(e) if e.error_len().is_none() => {
                let valid = e.valid_up_to();
                block.copy_within(valid..filled, 0);
                filled - valid
            }
            Err(_) => {
                return Some(FileText {
                    utf8: false,
                    blank: false,
                })
            }
        };
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    Some(FileText {
        utf8: carried == 0,
        blank: blank && carried == 0,
    })
}

/// One source [`defer_windowed_lazy_sources`] defers: the text read of it so far, the documents of its
/// first chunk in that text, the rest of it to read, and the bytes of a BOM before the text that jq's
/// first read of it held ([`Seam::lead`], #7569).
pub(super) type WindowedLazySource = (String, Vec<(usize, usize)>, LazyRest, usize);

/// The read of a stream the lazy route reads a window at a time, for [`get_inputs`] to hand over:
/// `sources` deferred in order, each with the text read of it so far, the documents of its first chunk
/// in that text, and the rest of it to read. A lone source starts on its front (#6451, #7023), with a
/// chunk scanned; each of several files on none of it (#7024). Every file opened, and every one is UTF-8,
/// so none is a substitution; how the stream ends is settled when the producer's scan gets there.
pub(super) fn defer_windowed_lazy_sources(
    files: &[PathBuf],
    opened: &mut Vec<PathBuf>,
    sources: Vec<WindowedLazySource>,
) -> Inputs {
    *opened = files.to_vec();
    let mut locations =
        InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
    locations.eof_tail = Some(EofTail {
        newlines: 0,
        unknown: true,
    });
    let last_source = locations.last_src();
    for (src, (text, spans, rest, lead)) in sources.into_iter().enumerate() {
        let seam = Seam { lead, ..Seam::NONE };
        let more = LazyMore {
            scanned_to: spans.last().map_or(0, |&(_, end)| end),
            chunks: usize::from(!spans.is_empty()),
            seams: vec![seam.clone()],
            last_source,
            last_span: None,
            recorded_tail: None,
            rest: Some(rest),
            // #7987 step 7b: a fault in these sources is read by jq's reader model.
            model: true,
            sync_before: None,
        };
        defer_lazy_start(std::rc::Rc::new(text), spans, src, seam, Some(more));
    }
    mark_lazy_stream_end(true);
    (Vec::new(), locations, None, Vec::new())
}

/// What [`lone_lazy_start`] made of the front of a lone source.
pub(super) enum LoneStart {
    /// A clean first chunk with more after it: the text up to the last whole character read, the
    /// chunk's documents in it, and the rest of the source.
    Lazy {
        text: String,
        spans: Vec<(usize, usize)>,
        rest: LazyRest,
        /// The BOM before `text`, which jq's first read held (#7569).
        lead: usize,
        /// The bytes `text` is jq's substitution of, for a stream whose front is not UTF-8 (#7738).
        lossy: Option<LossySource>,
    },
    /// Every byte of the source, read for the route that reads it whole.
    Read(Vec<u8>),
    /// Nothing kept: the file is read as it always was (and a failure reported there).
    Declined,
    /// The front of a source whose mark breaks off in it, for jq's reader model, which is stuck on
    /// `Malformed BOM` within the front's first read (#7987, step 7): the rest is never read.
    BrokenMark(Vec<u8>),
}

/// The front of a lone source, for a run [`lone_lazy_read`] admits (#6451). When the lazy route's
/// first chunk is all in it and clean, with more text after, that chunk is where the program
/// starts and the rest is read when the scan reaches it; anything else reads the source whole, as
/// before. The chunk is the one the route scans over the whole text: it ends at a document with a
/// byte after it in the front, and the scan reads nothing past that byte. The lines the producer
/// counts for it read on to the next newline, so a front with none after the chunk is turned down.
///
/// A first chunk the front ends inside (a first document longer than the front, #7447) is read on
/// for, twice as far each time, as the windows after the front read on for a long document: while
/// what was read may still end it (the text ends inside a container or string, after a document with
/// no newline or byte after it, or inside a number), and up to the end of the source, which is then
/// read whole as before. Turning such a start down read the whole of a file whose first line was over
/// 256 KiB, where jq, and this route for the same line anywhere later, holds a line.
///
/// The buffer is not sized for the whole of a file (#7502): room for the windows read onto the text,
/// as for standard input. Under an address-space limit smaller than the file, an infallible
/// reservation of its length aborted a run that reads a window at a time.
pub(super) fn lone_lazy_start(files: &[PathBuf]) -> Result<LoneStart> {
    let front = lazy_prefix_bytes();
    // #7260: room for the windows read onto the text after the front, so the text is not grown by
    // doubling as they are (a 2.5 MiB buffer copied out of a 1.25 MiB one at the peak); room not
    // written to is not memory the run holds.
    let room = front + 2 * lazy_window_bytes();
    // A regular file's length, which a read whole of it is sized for; `None` for standard input and for
    // a pipe named on the command line (#7478), which are read as a stream.
    let dash = files.first().is_some_and(|path| is_stdin_dash(path));
    // Whether the source is a terminal (#7742), asked only of a source read as a stream.
    let mut terminal = false;
    // Its descriptor (#7812), which only a unix build assigns below (#7388).
    #[cfg(unix)]
    let mut terminal_fd: i32 = 0;
    #[cfg(not(unix))]
    let terminal_fd: i32 = 0;
    let (mut reader, len): (Box<dyn std::io::Read>, Option<usize>) = match files.first() {
        // #7478: `-` is standard input, read below as an unnamed one is (named `<stdin>`), unless a
        // route before has read it whole already.
        Some(_) if dash && DASH_STDIN.with(|cache| cache.borrow().is_some()) => {
            return Ok(LoneStart::Read(dash_stdin_bytes()?)); // patchcov: coverage tolerate-line reason="unreachable today: no route before this one reads a lone `-`; kept so a cached read is never read again"
        }
        Some(path) if !dash => {
            let Ok(file) = std::fs::File::open(path) else {
                return Ok(LoneStart::Declined);
            };
            // A file the front holds whole gains nothing, and a directory keeps its route, which
            // reports it. #7478: a FIFO, a socket or a device (`<(cmd)`, `/dev/stdin` on a pipe) gives
            // its bytes once, so it is read here as standard input is, from the open just made, and
            // never turned back once read: the route that reads it whole read it to its end before the
            // program started, which never ends over an endless producer. [`read_as_stream`] is the one
            // judgement of that the other routes make too (#7737).
            match file.metadata().map(|meta| {
                (
                    meta.is_file(),
                    read_as_stream(meta.file_type()),
                    usize::try_from(meta.len()),
                )
            }) {
                Ok((true, _, Ok(len))) if len > front => (Box::new(file), Some(len)),
                Ok((_, true, _)) => {
                    terminal = file.is_terminal();
                    #[cfg(unix)]
                    {
                        terminal_fd = std::os::fd::AsRawFd::as_raw_fd(&file);
                    }
                    (Box::new(file), None)
                }
                _ => return Ok(LoneStart::Declined),
            }
        }
        _ => {
            let pushed_back = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take());
            // #7126: standard input that cannot be read is empty, and ends the run with exit 2.
            if crate::cli::stdin_access::unreadable() {
                note_stdin_read_failed();
                return Ok(LoneStart::Read(Vec::new()));
            }
            // A terminal a probe has read from hands its lines back, and is read on as a stream.
            terminal = pushed_back.is_none() && std::io::stdin().is_terminal();
            let stdin = std::io::Cursor::new(pushed_back.unwrap_or_default())
                .chain(super::stdin_offset::Stdin);
            (Box::new(stdin), None)
        }
    };
    // #7742: a terminal is typed into, so nothing of it is read until the program asks for its first
    // input, and then a line at a time, as jq's `fgets` reads it: `-n input` answers the first line as it
    // is typed, and a program that never gets to `input` never waits for the terminal. A front of 256 KiB
    // waited for that much typing or for a `^D` before the program ran.
    if terminal {
        return Ok(LoneStart::Lazy {
            text: String::new(),
            spans: Vec::new(),
            rest: LazyRest {
                windows: window::LineWindows::new(reader, None, lazy_window_bytes(), Vec::new())
                    .typed_into()
                    .ready_on(terminal_fd)
                    .of_kind(window::SourceKind::Stream),
            },
            lead: 0,
            lossy: None,
        });
    }
    let from_stdin = files.is_empty() || dash;
    // Standard input or a named stream: its length is not known, and what is read of it is not read
    // again, so a read past the front is never turned down.
    let streamed = len.is_none();
    // #7738: what a fault or a byte that is not UTF-8 does to the source: a stream named on the command
    // line is known one now, standard input is judged when a failure asks (a file redirected onto it
    // keeps the read whole it had).
    let kind = match (streamed, from_stdin) {
        (false, _) => window::SourceKind::File,
        (true, false) => window::SourceKind::Stream,
        (true, true) => window::SourceKind::Stdin,
    };
    let mut bytes = Vec::with_capacity(len.map_or(room, |len| len.min(room)));
    // A file longer than the front is known to be, so its first chunk is looked for in the first
    // [`LAZY_START_BYTES`] of it and the front is read only when that holds no whole chunk (#7264):
    // reading 256 KiB first was a tenth of `-n 'first(inputs)|.id'`'s time. Standard input may end
    // anywhere, and that it holds a front's worth is how it is told from a short source, so it reads
    // the front at once.
    let mut want = if streamed {
        front
    } else {
        front.min(LAZY_START_BYTES)
    };
    // #7812: jq's parser over a long value the front of a stream is read on for ([`open_value_faults_in`]).
    let mut front_check: Option<OpenValueCheck> = None;
    let more = loop {
        let read = reader
            .by_ref()
            .take((want - bytes.len()) as u64)
            .read_to_end(&mut bytes);
        if read.is_err() {
            // #7126: a standard input that fails (a directory) is the empty stream jq reads, plus
            // what came before the failure, and ends the run with exit 2.
            return if from_stdin {
                note_stdin_read_failed();
                Ok(LoneStart::Read(bytes))
            } else if streamed {
                // patchcov: coverage tolerate reason="untestable: a read that fails after the pipe opened"
                // A named stream cannot be read again: what it gave is the stream.
                Ok(LoneStart::Read(bytes))
                // patchcov: coverage end
            } else {
                // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
                Ok(LoneStart::Declined)
                // patchcov: coverage end
            };
        }
        // The whole source (stdin's end, or a file that shrank).
        if bytes.len() < want {
            return Ok(LoneStart::Read(bytes));
        }
        // The scan reads the text after the BOM jq skips (#5291), as `get_inputs` strips it.
        let bom = crate::cli::front_matter::leading_bom_len(&bytes);
        // #7863: a mark that breaks off in the front is jq's fault for good, which the substituted
        // text the route reads would hide (`EF 31` is `U+FFFD` and `1` there).
        if crate::cli::front_matter::StreamBomMatch::default().breaks_in(&bytes) {
            // #7987 step 7: jq's reader model reads it, and is stuck on `Malformed BOM` in its first
            // read, which the front holds: nothing past the front is ever read (#5804 retired on a
            // long pipe's lazy route).
            return Ok(LoneStart::BrokenMark(bytes));
        }
        let utf8 = succinctly::text::utf8::is_utf8(&bytes[bom..]);
        // Up to the last whole character: the front may end inside one.
        let valid_end = if utf8 {
            bytes.len()
        } else {
            match std::str::from_utf8(&bytes[bom..]) {
                Ok(_) => bytes.len(),
                Err(e) if e.error_len().is_none() => bom + e.valid_up_to(),
                Err(_) => bom,
            }
        };
        // #7738: a front a stream cannot start on (a byte that is not UTF-8) is not read to the end of
        // the stream: the front up to its last line break is jq's substitution of it, and the route reads
        // the stream on a window at a time from there.
        if !utf8 && streamed {
            if let Some((text, lossy, pending)) = lossy_stream_front(&bytes, bom, kind) {
                return Ok(LoneStart::Lazy {
                    text,
                    spans: Vec::new(),
                    rest: LazyRest {
                        windows: window::LineWindows::new(
                            reader,
                            None,
                            lazy_window_bytes(),
                            pending,
                        )
                        .of_kind(window::SourceKind::Stream),
                    },
                    lead: bom,
                    lossy: Some(lossy),
                });
            }
        }
        // The line of a document is jq's count through the read that completes it, which runs to the
        // next newline ([`LineCounter::read_end_line`]): a newline after the chunk's last document
        // keeps every count the chunk needs, and the newline the counter keeps for the next, in the
        // front.
        let scanned = std::str::from_utf8(&bytes[bom..valid_end])
            .ok()
            .map(|text| {
                let chunk = lazy_json_scan_chunk(text, 0, lazy_chunk_budget(0));
                let newline_after = chunk
                    .spans
                    .last()
                    .is_some_and(|&(_, end)| text.as_bytes()[end..].contains(&b'\n'));
                (chunk, newline_after)
            });
        match scanned {
            Some((chunk, true)) if chunk.end == ChunkEnd::More => {
                break Some((chunk, bom, valid_end));
            }
            // #7447: past the front, read on only while more text may end the first chunk: a fault
            // no byte can change, a BOM or text that is not UTF-8 is read whole at once, as before.
            // #7812: in a stream, so is a fault inside a container or string that is still open, once jq's
            // parser meets it (the scan's open tail is a bracket and quote count).
            Some((chunk, _))
                if want >= front
                    && chunk.end == ChunkEnd::Fault
                    && (!chunk.open_tail
                        || (streamed
                            && open_value_faults_in(
                                &bytes[bom..valid_end],
                                chunk.spans.last().map_or(0, |&(_, end)| end),
                                &mut front_check,
                            )
                            && window::judge_kind(kind) == window::SourceKind::Stream)) =>
            {
                // #7738: a stream is not read to its end for its fault: the route starts on the front
                // with no document scanned, and its scan meets the fault and reports it from what has
                // been read ([`lazy_scan_on`]).
                if streamed && window::judge_kind(kind) == window::SourceKind::Stream {
                    let pending = bytes.split_off(valid_end);
                    bytes.drain(..bom);
                    let text = String::from_utf8(bytes).expect("the front was validated");
                    return Ok(LoneStart::Lazy {
                        text,
                        spans: Vec::new(),
                        rest: LazyRest {
                            windows: window::LineWindows::new(
                                reader,
                                None,
                                lazy_window_bytes(),
                                pending,
                            )
                            .of_kind(window::SourceKind::Stream),
                        },
                        lead: bom,
                        lossy: None,
                    });
                }
                break None;
            }
            None if want >= front => break None,
            _ => {}
        }
        want = if want < front {
            front
        } else {
            want.saturating_mul(2)
        };
    };
    #[cfg(test)]
    LONE_START_READ.with(|n| n.set(bytes.len()));
    if let Some((chunk, bom, valid_end)) = more {
        let read_len = bytes.len();
        let pending = bytes.split_off(valid_end);
        bytes.drain(..bom);
        match String::from_utf8(bytes) {
            Ok(text) => {
                return Ok(LoneStart::Lazy {
                    text,
                    lead: bom,
                    lossy: None,
                    spans: chunk.spans,
                    rest: LazyRest {
                        windows: {
                            let windows = window::LineWindows::new(
                                reader,
                                // No length: a file is read to the end it has when the reads get
                                // there, as jq reads it (#7446), and stdin ends at a short read.
                                None,
                                lazy_window_bytes(),
                                pending,
                            )
                            .of_kind(kind);
                            // A start on fewer bytes than the front reads the rest of the front
                            // first, so the windows after it fall where they did when it read all.
                            if read_len < front {
                                windows.with_first_window(front - read_len)
                            } else {
                                windows
                            }
                        },
                    },
                });
            }
            // patchcov: coverage tolerate reason="unreachable: the bytes were validated above"
            Err(e) => {
                bytes = e.into_bytes();
                bytes.extend(pending);
            } // patchcov: coverage end
        }
    }
    // A file is read whole into room for its length. One there is no room for is left to the route
    // that reads it whole as it always did, where the failure to allocate is reported (#7502).
    if let Some(len) = len {
        // patchcov: coverage tolerate reason="untestable: an allocation that fails"
        if bytes
            .try_reserve_exact(len.saturating_sub(bytes.len()))
            .is_err()
        {
            return Ok(LoneStart::Declined);
        }
        // patchcov: coverage end
    }
    match reader.read_to_end(&mut bytes) {
        Ok(_) => Ok(LoneStart::Read(bytes)),
        // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
        // #7576: the rest of standard input, read whole, is jq's `cannot allocate memory` when it
        // does not fit, not a stream that ended where the room did.
        Err(error) if from_stdin && error.kind() == std::io::ErrorKind::OutOfMemory => {
            abort_cannot_allocate()
        }
        Err(_) if from_stdin => {
            note_stdin_read_failed();
            Ok(LoneStart::Read(bytes))
        }
        // A named stream cannot be read again (#7478).
        Err(_) if streamed => Ok(LoneStart::Read(bytes)),
        Err(_) => Ok(LoneStart::Declined),
        // patchcov: coverage end
    }
}
