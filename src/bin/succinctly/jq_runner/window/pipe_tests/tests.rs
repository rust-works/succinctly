use super::super::LineCounter;
use super::*;
use std::io::{Seek, SeekFrom, Write};

/// A backslash, so the escapes below are spelled where they are built.
const BS: char = '\\';

/// What a run over `text` sees: each document (as text) and its line, the fault the splitter stops
/// at, and the largest window held.
#[derive(Debug, PartialEq)]
struct Run {
    docs: Vec<(Vec<u8>, usize)>,
    fault: Option<usize>,
}

fn drain(reader: &mut WindowedFile) -> (Run, usize) {
    let mut run = Run {
        docs: Vec::new(),
        fault: None,
    };
    let mut peak = 0;
    while let Some(window) = reader.next_window().expect("reads") {
        peak = peak.max(window.raw.len());
        let mut counter = LineCounter::new(window.raw);
        counter.set_lines_before(window.lines_before);
        for &(start, end) in &window.values {
            run.docs
                .push((window.raw[start..end].to_vec(), counter.read_end_line(end)));
        }
        run.fault = window.split_error.map(|at| window.offset + at);
    }
    (run, peak)
}

/// `text` read as a pipe: the first `front` bytes as the probe took them, the rest from the source.
/// A file stands in for the pipe, which the reader reads only in order (a real one is below).
fn piped(text: &[u8], front: usize, block: usize) -> (Run, usize, Option<String>) {
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(text).expect("written");
    let front = front.min(text.len());
    file.seek(SeekFrom::Start(front as u64)).expect("seeked");
    let seen = SeenFault::default();
    let mut reader = WindowedFile::from_pipe(
        Rc::new(file),
        text[..front].to_vec(),
        None,
        block,
        seen.clone(),
    );
    let (run, peak) = drain(&mut reader);
    let fault = Reread::seen(seen).stream_fault();
    (run, peak, fault)
}

/// `text` read as a pipe whose probe read it in `blocks` blocks of `block` bytes (#7260): the first is
/// the front, the rest are read before the source.
fn piped_blocks(text: &[u8], blocks: usize, block: usize) -> (Run, usize, Option<String>) {
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(text).expect("written");
    let probe = (blocks * block).min(text.len());
    file.seek(SeekFrom::Start(probe as u64)).expect("seeked");
    let mut read: std::collections::VecDeque<Vec<u8>> =
        text[..probe].chunks(block).map(<[u8]>::to_vec).collect();
    let front = read.pop_front().unwrap_or_default();
    let seen = SeenFault::default();
    let mut reader =
        WindowedFile::from_pipe(Rc::new(file), front, None, block, seen.clone()).then_reads(read);
    let (run, peak) = drain(&mut reader);
    let fault = Reread::seen(seen).stream_fault();
    (run, peak, fault)
}

/// The same text as a regular file, which words its fault by reading itself again.
fn as_file(text: &[u8], block: usize) -> (Run, Option<String>) {
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(text).expect("written");
    file.rewind().expect("rewound");
    let reread = Reread::new(&file, 0, text.len() as u64, PathBuf::new()).expect("reread");
    let mut reader = WindowedFile::new(file, text.len() as u64, block);
    (drain(&mut reader).0, reread.stream_fault())
}

fn assert_same(text: &[u8], block: usize) {
    let (file_run, file_fault) = as_file(text, block);
    // The fault is the whole stream's first, as jq's parser words it.
    let bom = crate::cli::front_matter::leading_bom_len(text);
    assert_eq!(
        file_fault,
        succinctly::jq::jq_stream_fault([&text[bom..]], 1, 0),
        "the file route at block {block}: {:?}",
        String::from_utf8_lossy(text)
    );
    for front in [0, 1, block, text.len() / 2, text.len()] {
        let (run, _, fault) = piped(text, front, block);
        assert_eq!(
            run,
            file_run,
            "documents at block {block}, front {front}: {:?}",
            String::from_utf8_lossy(text)
        );
        assert_eq!(
            fault,
            file_fault,
            "fault at block {block}, front {front}: {:?}",
            String::from_utf8_lossy(text)
        );
    }
    // #7260: a probe read in blocks, of every count up to the whole text.
    for blocks in [1, 2, 4, text.len() / block.max(1) + 1] {
        let (run, _, fault) = piped_blocks(text, blocks, block);
        assert_eq!(run, file_run, "documents at block {block}, {blocks} blocks");
        assert_eq!(fault, file_fault, "fault at block {block}, {blocks} blocks");
    }
}

/// The documents of the many-shapes test, and ones the splitter delimits that jq's parser turns
/// down, or that only jq's parser can certify: a fault inside a document a filter may never read is
/// still the stream's first, wherever the window that held it went.
fn line(pick: u64) -> Vec<u8> {
    let deep = |n: usize| format!("{}{}\n", "[".repeat(n), "]".repeat(n));
    match pick % 24 {
        0 => b"{\"a\":[1,2,{\"b\":null}]}\n".to_vec(),
        1 => b"[1,\n 2,\n 3]\n".to_vec(),
        2 => b"\"str\" 12 true\n".to_vec(),
        3 => b"\n\n".to_vec(),
        4 => b"   {} []  \n".to_vec(),
        5 => b"-1.5e-3\n".to_vec(),
        6 => b"{\"k\":\"v\"}{\"k\":\"w\"}\n".to_vec(),
        7 => b"null\n".to_vec(),
        8 => "{\"s\":\"caf\u{e9} \u{20ac} \u{1f600}\"}\n".into(),
        9 => format!("{{\"e\":\"a{BS}\"b{BS}{BS}c{BS}u00e9{BS}n\"}}\n").into(),
        10 => b"{\"k\":1}\r\n".to_vec(),
        11 => b"{\"deep\":{\"x\":[[]]}}\n".to_vec(),
        // Only jq's parser can tell these are fine.
        12 => b"nan 01 [NaN,-Infinity]\n".to_vec(),
        13 => deep(140).into(),
        14 => b"{\"s\":\"\xff\xfe\"}\n".to_vec(),
        15 => b"0012\n".to_vec(),
        // And these are faults the splitter does not see.
        16 => b"{\"m\":[1 2]}\n".to_vec(),
        17 => b"{\"m\" 1}\n".to_vec(),
        18 => b"[1,,2]\n".to_vec(),
        19 => format!("[\"{BS}x\"]\n").into(),
        20 => b"{\"t\":\"a\tb\"}\n".to_vec(),
        21 => format!("{{\"u\":\"{BS}ud800\"}}\n").into(),
        22 => deep(300).into(),
        _ => b"[1,\xff]\n".to_vec(),
    }
}

#[test]
fn a_pipe_words_the_first_fault_wherever_its_window_went_7024() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..80 {
        let mut text = Vec::new();
        if round % 9 == 5 {
            text.extend_from_slice(b"\xEF\xBB\xBF");
        }
        for _ in 0..(5 + next() % 40) {
            // Mostly documents that are fine, so the fault is often deep in the stream.
            let pick = next();
            let pick = if pick % 3 == 0 { pick } else { pick % 12 };
            text.extend(line(pick));
        }
        if round % 4 == 1 {
            text.pop();
        }
        if round % 5 == 2 {
            text.extend_from_slice(b"}\n");
        }
        if round % 7 == 3 {
            text.extend_from_slice(b"[1,\n");
        }
        if round % 11 == 4 {
            text.extend_from_slice(b"12x\n{\"after\":1}\n");
        }
        for &block in &[1usize, 3, 7, 16, 100, 1 << 20] {
            assert_same(&text, block);
        }
    }
}

#[test]
fn each_shape_alone_and_after_others_words_as_the_file_does_7024() {
    for pick in 0..24 {
        for before in [&b""[..], b"{\"x\":1}\n", b"\n\n  \n", b"12 "] {
            for after in [&b""[..], b"{\"y\":2}\n", b"\n\n", b"]", b"{"] {
                let text = [before, &line(pick), after].concat();
                for &block in &[1usize, 5, 64, 1 << 20] {
                    assert_same(&text, block);
                }
            }
        }
    }
}

#[test]
fn a_pipe_holds_a_window_not_the_stream_7024() {
    let text = "{\"name\":\"n\",\"v\":[1,2,3]}\n".repeat(4_000);
    let (run, peak, fault) = piped(text.as_bytes(), 1_000, 1_000);
    assert_eq!(run.docs.len(), 4_000);
    assert_eq!(fault, None);
    assert!(peak < 4_000, "{peak}");
}

/// The probe's front is handed out a block at a time from the buffer it was read into (#7266): no
/// window is much over a block, and the buffer is never grown, where a block read onto the front
/// doubled it and made one window of the front and a block, which the certifier copied whole. The
/// documents, their lines and a BOM skipped at the front are the file route's.
#[test]
fn a_pipe_hands_its_probe_out_a_block_at_a_time_7266() {
    let line = "{\"name\":\"n\",\"v\":[1,2,3]}\n";
    let block = 1_000;
    let mut text = b"\xEF\xBB\xBF".to_vec();
    text.extend(line.repeat(2_000).as_bytes());
    let front = 4 * block;
    for front in [front, front + 3, text.len()] {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&text).expect("written");
        file.seek(SeekFrom::Start(front as u64)).expect("seeked");
        let probe = text[..front].to_vec();
        let capacity = probe.capacity();
        let seen = SeenFault::default();
        let mut reader = WindowedFile::from_pipe(Rc::new(file), probe, None, block, seen.clone());
        let (run, peak) = drain(&mut reader);
        // A window keeps the line the last one ended on, and the read after the probe completes
        // the part of a line it ends with.
        assert!(
            peak <= block + 2 * line.len(),
            "front {front}: window of {peak}"
        );
        // #7260: a window the certifying thread still reads keeps its bytes in a buffer of its
        // own, a block and a line, so the text is never more than the probe's buffer either.
        assert!(
            reader.text_capacity() <= capacity,
            "front {front}: grown to {}",
            reader.text_capacity()
        );
        assert_eq!(seen.get(), None);
        assert_eq!(run, as_file(&text, block).0, "front {front}");
    }
}

/// #7260: the certifying thread reads each window's own buffer, not a copy. A window it still holds
/// when the next is asked for keeps its bytes in a buffer of its own; one it is done with is the
/// buffer again. Either way the windows are the file route's.
#[test]
fn a_window_the_thread_still_reads_is_kept_apart_7260() {
    let line = "{\"name\":\"n\",\"v\":[1,2,3]}\n";
    let text = line.repeat(400);
    let block = 1_000;
    for hold in [false, true] {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(text.as_bytes()).expect("written");
        file.seek(SeekFrom::Start(block as u64)).expect("seeked");
        let seen = SeenFault::default();
        let mut reader = WindowedFile::from_pipe(
            Rc::new(file),
            text.as_bytes()[..block].to_vec(),
            None,
            block,
            seen.clone(),
        );
        let mut run = Vec::new();
        let mut windows = 0;
        loop {
            // The thread's share of the last window, while it would still read it.
            let held = hold.then(|| reader.held.clone()).flatten();
            let Some(window) = reader.next_window().expect("reads") else {
                break;
            };
            windows += 1;
            run.extend(
                window
                    .values
                    .iter()
                    .map(|&(start, end)| window.raw[start..end].to_vec()),
            );
            drop(held);
        }
        assert_eq!(seen.get(), None);
        assert_eq!(run.len(), 400, "hold {hold}");
        assert!(windows > 2, "{windows}");
        if hold {
            // Every window but the first is asked for while the one before is held.
            assert_eq!(reader.kept_apart, windows - 1, "hold {hold}");
        }
        let want: Vec<Vec<u8>> = as_file(text.as_bytes(), block)
            .0
            .docs
            .into_iter()
            .map(|(doc, _)| doc)
            .collect();
        assert_eq!(run, want, "hold {hold}");
    }
}

/// A real pipe, written while it is read, with a fault in an early document that is long gone by the
/// end, and the front a probe took.
#[cfg(unix)]
#[test]
fn a_real_pipe_is_read_in_windows_and_keeps_its_first_fault_7024() {
    let mut text = b"{\"a\":1}\n{\"b\":[1 2]}\n".to_vec();
    text.extend("{\"c\":\"ccccccccccccccc\"}\n".repeat(20_000).as_bytes());
    text.extend_from_slice(b"{\"d\":");
    let (reader, mut writer) = std::io::pipe().expect("a pipe");
    let written = text.clone();
    let feeder = std::thread::spawn(move || writer.write_all(&written).expect("written"));
    let mut file = File::from(std::os::fd::OwnedFd::from(reader));
    let mut front = vec![0u8; 100];
    file.read_exact(&mut front).expect("the front");
    let seen = SeenFault::default();
    let mut windows = WindowedFile::from_pipe(Rc::new(file), front, None, 4_096, seen.clone());
    let (run, peak) = drain(&mut windows);
    feeder.join().expect("the feeder");
    assert_eq!(run.docs.len(), 20_002);
    assert!(run.fault.is_some());
    assert!(peak < 16_384, "{peak}");
    assert_eq!(
        seen.get(),
        succinctly::jq::jq_stream_fault([&text[..]], 1, 0)
    );
    assert_eq!(
        seen.get().as_deref(),
        Some("Expected separator between values at line 2, column 10")
    );
}

/// A window costs jq's parser one read at most, however many of its documents the validator turns
/// down: a stream of `NaN`s (jq reads them; the validator does not) is read once, not once a document.
#[test]
fn documents_the_validator_turns_down_cost_one_read_a_window_7024() {
    let mut text = "{\"v\":NaN}\n".repeat(5_000).into_bytes();
    text.extend_from_slice(b"{\"x\":");
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(&text).expect("written");
    file.rewind().expect("rewound");
    let seen = SeenFault::default();
    let mut reader = WindowedFile::from_pipe(Rc::new(file), Vec::new(), None, 4_096, seen.clone());
    let mut windows = 0;
    while reader.next_window().expect("reads").is_some() {
        windows += 1;
    }
    assert!(windows > 5, "{windows}");
    assert!(
        reader.exact_reads() <= windows,
        "{} reads, {windows} windows",
        reader.exact_reads()
    );
    assert_eq!(
        seen.get(),
        succinctly::jq::jq_stream_fault([&text[..]], 1, 0)
    );
}

/// A reader of the fault waits for the windows handed to the certifier: what it reads is what the
/// windows certified before the filter ran would have kept (#7106).
#[test]
fn the_fault_is_read_after_the_windows_in_flight_are_certified_7106() {
    let seen = SeenFault::default();
    seen.begin();
    seen.begin();
    let certifier = {
        let seen = seen.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            seen.finish(Some("the first".into()), None, false);
            std::thread::sleep(std::time::Duration::from_millis(50));
            seen.finish(Some("a later one".into()), None, false);
        })
    };
    // Both windows are certified by the time it answers, and the first fault is the stream's.
    assert_eq!(seen.get().as_deref(), Some("the first"));
    assert_eq!(seen.lock().in_flight, 0);
    certifier.join().expect("the certifier");
}

/// A window waits for a place while two others are in flight, so the copies of the text stay at two.
#[test]
fn a_third_window_waits_for_one_of_two_in_flight_7106() {
    let seen = SeenFault::default();
    seen.begin();
    seen.begin();
    let certifier = {
        let seen = seen.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            seen.finish(None, None, false);
        })
    };
    seen.begin();
    // Only after one of the two was certified: two are in flight again, not three.
    assert_eq!(seen.lock().in_flight, CERTIFIER_WINDOWS_IN_FLIGHT);
    certifier.join().expect("the certifier");
}

/// A certifier that panicked is not read as a stream without a fault.
#[test]
#[should_panic(expected = "certifies the windows panicked")]
fn a_certifier_that_panicked_is_not_a_stream_without_a_fault_7106() {
    let seen = SeenFault::default();
    seen.begin();
    seen.finish(None, None, true);
    seen.get();
}

/// Only a pipe starts the thread: a regular file's windows are not certified at all.
#[test]
fn a_regular_file_starts_no_certifier_7106() {
    let text = "{\"a\":1}\n".repeat(2_000);
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(text.as_bytes()).expect("written");
    file.rewind().expect("rewound");
    let mut reader = WindowedFile::new(file, text.len() as u64, 4_096);
    while reader.next_window().expect("reads").is_some() {}
    assert!(reader.certifier.is_none());
}

/// A pipe starts one thread with its first window, and its windows reach it through two buffers that
/// are used again, however many there are.
#[test]
fn a_pipe_certifies_many_windows_on_one_thread_7106() {
    let text = "{\"a\":1,\"b\":[1,2,3]}\n".repeat(40_000);
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(text.as_bytes()).expect("written");
    file.rewind().expect("rewound");
    let seen = SeenFault::default();
    let mut reader = WindowedFile::from_pipe(Rc::new(file), Vec::new(), None, 4_096, seen.clone());
    let mut windows = 0;
    let mut buffers = std::collections::HashSet::new();
    while reader.next_window().expect("reads").is_some() {
        windows += 1;
    }
    assert!(windows > 100, "{windows}");
    assert_eq!(seen.get(), None);
    assert_eq!(reader.exact_reads(), 0);
    // The recycled buffers: only a few were ever made (each holds a window of 4 KiB or so).
    let worker = reader
        .certifier
        .as_ref()
        .and_then(|c| c.worker.as_ref())
        .expect("started");
    while let Ok(buffer) = worker.recycled.try_recv() {
        buffers.insert(buffer.as_ptr() as usize);
    }
    assert!(
        buffers.len() <= CERTIFIER_WINDOWS_IN_FLIGHT + 1,
        "{}",
        buffers.len()
    );
}

/// A window over the copy limit (one document bigger than a few windows) is certified on the filter's
/// own thread, over the buffer, and a fault after it is worded as the whole stream words it.
#[test]
fn a_window_over_the_copy_limit_is_certified_without_a_copy_7106() {
    let mut text = b"[".to_vec();
    text.extend("1,".repeat(certifier_copy_limit()).as_bytes());
    text.extend_from_slice(b"2]\n{\"x\":");
    // The whole stream is what the probe read, and its first line break ends the big document, so
    // the first window is that document (a window made of the probe ends at its first block's last
    // line break, #7266, and this one has none). A small line before it would be a window of its
    // own, which would start the thread.
    let file = tempfile::tempfile().expect("a temp file");
    let seen = SeenFault::default();
    let mut reader =
        WindowedFile::from_pipe(Rc::new(file), text.clone(), None, 4_096, seen.clone());
    while reader.next_window().expect("reads").is_some() {}
    assert!(seen.get().is_some());
    assert_eq!(
        seen.get(),
        succinctly::jq::jq_stream_fault([&text[..]], 1, 0)
    );
    // Certified here, over the buffer: no thread was started for it.
    assert!(reader.certifier.as_ref().expect("a pipe").worker.is_none());
}

/// The last window is not certified as it is handed out (#7294): its buffer is shared with the
/// certifier, not copied, and certified when the fault is asked for, as it was before; a fault an
/// earlier window holds is the stream's first, and the last is then not certified at all.
#[test]
fn the_last_window_is_certified_when_the_fault_is_asked_for_7294() {
    let big = |tail: &str| {
        let mut text = b"{\"v\":[".to_vec();
        text.extend("1,".repeat(20_000).as_bytes());
        text.extend_from_slice(format!("1],\"m\":{tail}}}").as_bytes());
        text
    };
    let early = b"{\"e\":[1 2]}\n".to_vec();
    // The stream, how much of it the probe took, and how many reads by jq's parser certifying it
    // takes in all: one for a document the validator turns down, none for a fault at the end of
    // the stream (the end's own wording) or for none.
    for (front, text, reads) in [
        // One document, read on past the probe and read whole in it; one cut short; one after
        // small documents, which start the thread; one with no fault.
        (100, big("[1 2]"), 1),
        (usize::MAX, big("[1 2]"), 1),
        (100, big("[1 2]")[..30_000].to_vec(), 0),
        (
            100,
            [b"{\"a\":1}\n2 3\n".to_vec(), big("[1 2]")].concat(),
            1,
        ),
        (100, big("1"), 0),
        // The early fault is the stream's first: the last window's is never read.
        (
            100,
            [early.clone(), b"{\"a\":1}\n".repeat(500), big("[1 2]")].concat(),
            1,
        ),
    ] {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&text).expect("written");
        let front = front.min(text.len());
        file.seek(SeekFrom::Start(front as u64)).expect("seeked");
        let seen = SeenFault::default();
        let mut reader = WindowedFile::from_pipe(
            Rc::new(file),
            text[..front].to_vec(),
            None,
            4_096,
            seen.clone(),
        );
        let mut last_raw = None;
        while let Some(window) = reader.next_window().expect("reads") {
            last_raw = Some(window.raw.as_ptr());
        }
        let what = String::from_utf8_lossy(&text[..40]).into_owned();
        // Unless the thread found the early fault first, the window handed out last is the
        // buffer the certifier holds, not yet certified.
        if !text.starts_with(&early) {
            let held = match &seen.lock().last {
                Some(Job {
                    text: JobText::Held(held, _),
                    ..
                }) => Arc::clone(held),
                _ => panic!("{what}: the last window is left for the reader of the fault"),
            };
            assert_eq!(Some(held.as_ptr()), last_raw, "{what}");
            assert!(Arc::ptr_eq(&held, reader.held.as_ref().expect("held")));
        }
        let expected = succinctly::jq::jq_stream_fault([&text[..]], 1, 0);
        assert_eq!(seen.get(), expected, "{what}");
        assert!(seen.lock().last.is_none(), "{what}");
        assert_eq!(reader.exact_reads(), reads, "{what}");
        // Asked again, it is not certified again.
        assert_eq!(seen.get(), expected, "{what}");
        assert_eq!(reader.exact_reads(), reads, "{what}");
    }
}

/// The same over-limit document after a small one (#7106's own shape): the small one is a window of
/// its own, which starts the thread, and the big one is then certified here (`certify_here`, after
/// the thread's window), with the fault after it worded on a later line, from a window that does
/// not start the stream.
#[test]
fn an_over_limit_window_after_the_thread_started_is_certified_here_7266() {
    let mut text = b"{\"a\":1}\n[".to_vec();
    text.extend("1,".repeat(certifier_copy_limit()).as_bytes());
    text.extend_from_slice(b"2]\n{\"x\":");
    let file = tempfile::tempfile().expect("a temp file");
    let seen = SeenFault::default();
    let mut reader =
        WindowedFile::from_pipe(Rc::new(file), text.clone(), None, 4_096, seen.clone());
    let mut origins = Vec::new();
    while let Some(window) = reader.next_window().expect("reads") {
        origins.push((window.origin, window.raw.len()));
    }
    assert!(origins.len() >= 2, "{origins:?}");
    assert!(origins[1].1 > certifier_copy_limit(), "{origins:?}");
    assert_ne!(origins.last().expect("windows").0, (1, 0), "{origins:?}");
    let fault = seen.get();
    assert_eq!(fault, succinctly::jq::jq_stream_fault([&text[..]], 1, 0));
    assert!(fault.is_some_and(|fault| fault.contains("line 3")));
    assert!(reader.certifier.as_ref().expect("a pipe").worker.is_some());
}

/// A document over several lines that does not end within a block of the probe is read as the
/// probe handed out whole read it (#7266): the rest of the probe and a block onto it, so no window
/// is more than the probe and a block, where the look-ahead read eight blocks onto the probe. One
/// that starts after windows of the probe were handed out reads its block into the room they
/// freed, so the buffer is not grown; documents back to back from the stream's front grow it as
/// the whole probe's first window did.
#[test]
fn a_document_over_several_lines_in_the_probe_reads_as_the_whole_probe_did_7266() {
    let block = 1_000;
    let pretty = |id: usize, len: usize| {
        let mut doc = format!("{{\"id\":{id},\"v\":[\n");
        while doc.len() < len {
            doc.push_str(" 12345,\n");
        }
        doc.push_str(" 0]}\n");
        doc
    };
    let record = "{\"id\":1,\"name\":\"n\"}\n";
    let back_to_back: String = (0..3).map(|id| pretty(id, 1_400)).collect();
    let partway = format!(
        "{}{}{}",
        record.repeat(60),
        pretty(9, 2_500),
        record.repeat(10)
    );
    let front = 4 * block;
    for (shape, grows) in [(back_to_back, true), (partway, false)] {
        let mut text = shape.into_bytes();
        text.extend(record.repeat(400).as_bytes());
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&text).expect("written");
        file.seek(SeekFrom::Start(front as u64)).expect("seeked");
        let probe = text[..front].to_vec();
        let capacity = probe.capacity();
        let seen = SeenFault::default();
        let mut reader = WindowedFile::from_pipe(Rc::new(file), probe, None, block, seen.clone());
        let (run, peak) = drain(&mut reader);
        assert!(peak <= front + block, "grows {grows}: window of {peak}");
        if !grows {
            assert!(reader.text_capacity() <= capacity, "grown");
        }
        assert_eq!(seen.get(), None);
        assert_eq!(run, as_file(&text, block).0, "grows {grows}");
    }
}

/// A window of the probe is not handed out with half a block or more of an open document at its
/// end, which the next window would hand out (and the certifier copy) again (#7266): records, then a
/// document over several lines that starts late in a block and ends past the next.
#[test]
fn a_window_of_the_probe_does_not_end_in_a_long_open_document_7266() {
    let block = 1_000;
    let record = "{\"id\":1,\"name\":\"n\"}\n";
    let mut text = record.repeat(60).into_bytes();
    text.extend_from_slice(b"{\"v\":[\n");
    while text.len() < 3_800 {
        text.extend_from_slice(b" 12345,\n");
    }
    text.extend_from_slice(b" 0]}\n");
    text.extend(record.repeat(300).as_bytes());
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(&text).expect("written");
    file.seek(SeekFrom::Start(4 * block as u64))
        .expect("seeked");
    let seen = SeenFault::default();
    let probe = text[..4 * block].to_vec();
    let mut reader = WindowedFile::from_pipe(Rc::new(file), probe, None, block, seen.clone());
    let (mut docs, mut end) = (0, 0usize);
    while let Some(window) = reader.next_window().expect("reads") {
        docs += window.values.len();
        // What this window hands out again of the one before: the line its last document ended
        // on, and an open document's text.
        let again = end.saturating_sub(window.offset);
        assert!(again <= block / 2, "{again} bytes handed out again");
        end = window.offset + window.raw.len();
    }
    assert_eq!(docs, 361);
    assert_eq!(seen.get(), None);
}

/// A document over several lines much longer than the probe, at the stream's front, is scanned
/// about as often as when the probe was handed out whole (#7266): the probe's first block, then
/// the probe and a block, the look-ahead of eight blocks and the rest, not a block of the probe
/// at a time.
#[test]
fn a_long_document_at_the_front_is_not_scanned_a_block_at_a_time_7266() {
    let block = 1_000;
    let mut text = b"{\"v\":[\n".to_vec();
    while text.len() < 10 * block {
        text.extend_from_slice(b" 12345,\n");
    }
    text.extend_from_slice(b" 0]}\n");
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(&text).expect("written");
    file.seek(SeekFrom::Start(4 * block as u64))
        .expect("seeked");
    let seen = SeenFault::default();
    let probe = text[..4 * block].to_vec();
    let mut reader = WindowedFile::from_pipe(Rc::new(file), probe, None, block, seen.clone());
    let (run, _) = drain(&mut reader);
    assert_eq!(run.docs.len(), 1);
    // 1 + 5 + 8 + 10 blocks, and a line's slack on each.
    assert!(
        reader.split_bytes <= 24 * block + 100,
        "scanned {}",
        reader.split_bytes
    );
    assert_eq!(seen.get(), None);
}

/// A document over several lines that is still open where the probe ends is read on a block at a
/// time to two blocks past the probe before the look-ahead of eight blocks (#7266): its window is
/// the document and about a block, which is what the probe handed out whole held for it.
#[test]
fn a_document_open_at_the_probes_end_is_read_on_a_block_at_a_time_7266() {
    let block = 1_000;
    let mut text = "{\"id\":1,\"name\":\"n\"}\n".repeat(75).into_bytes();
    let start = text.len();
    text.extend_from_slice(b"{\"v\":[\n");
    while text.len() < start + 3_900 {
        text.extend_from_slice(b" 12345,\n");
    }
    text.extend_from_slice(b" 0]}\n");
    let len = text.len() - start;
    assert!(start + len > 5 * block && start + len < 6 * block);
    text.extend("{\"id\":2,\"name\":\"m\"}\n".repeat(600).as_bytes());
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(&text).expect("written");
    file.seek(SeekFrom::Start(4 * block as u64))
        .expect("seeked");
    let seen = SeenFault::default();
    let probe = text[..4 * block].to_vec();
    let mut reader = WindowedFile::from_pipe(Rc::new(file), probe, None, block, seen.clone());
    let (run, peak) = drain(&mut reader);
    assert!(
        peak <= len + 2 * block,
        "a document of {len}: window of {peak}"
    );
    assert_eq!(seen.get(), None);
    assert_eq!(run, as_file(&text, block).0);
}

/// The probe's bytes move with a substitution in a window made of them (#7266): while nothing has
/// been read onto the probe, they end where the buffer does.
#[test]
fn a_substitution_in_the_probe_moves_where_it_ends_7266() {
    let mut text = Vec::new();
    for i in 0..300 {
        text.extend_from_slice(format!("{{\"i\":{i},\"s\":\"").as_bytes());
        text.extend_from_slice(b"\xff\xfe");
        text.extend_from_slice(b"\"}\n");
    }
    let file = tempfile::tempfile().expect("a temp file");
    let seen = SeenFault::default();
    let mut reader = WindowedFile::from_pipe(Rc::new(file), text.clone(), None, 1_000, seen);
    let window = reader.next_window().expect("reads").expect("a window");
    assert!(window.substituted);
    assert!(window.raw.len() < text.len());
    // #7260: the window's text is shared with the certifying thread, so it is held, not the buffer.
    let held = reader
        .held
        .as_ref()
        .map_or(reader.buf.len(), |text| text.len());
    assert_eq!(reader.front_end, held);
}

/// Where no thread could be started every window is certified on the filter's own thread, and the
/// answer is the one the thread gives (#7106).
#[test]
fn a_pipe_with_no_thread_certifies_as_the_thread_does_7106() {
    let mut text = "{\"a\":1,\"b\":[1,2,3]}\n".repeat(3_000).into_bytes();
    text.extend_from_slice(b"{\"v\":NaN}\n{\"w\":[1 2]}\n");
    text.extend("{\"c\":2}\n".repeat(3_000).as_bytes());
    let (mut faults, mut docs) = (Vec::new(), Vec::new());
    for threadless in [false, true] {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&text).expect("written");
        file.rewind().expect("rewound");
        let seen = SeenFault::default();
        let mut reader =
            WindowedFile::from_pipe(Rc::new(file), Vec::new(), None, 4_096, seen.clone());
        reader.certifier.as_mut().expect("a pipe").threadless = threadless;
        let (run, _) = drain(&mut reader);
        docs.push(run.docs.len());
        let started = reader.certifier.as_ref().expect("a pipe").worker.is_some();
        assert_eq!(started, !threadless);
        faults.push(seen.get());
    }
    assert!(faults[0].is_some() && docs[0] > 3_000);
    assert_eq!(docs[0], docs[1]);
    assert_eq!(faults[0], faults[1]);
    assert_eq!(
        faults[0],
        succinctly::jq::jq_stream_fault([&text[..]], 1, 0)
    );
}

/// Bytes that are not UTF-8 in a region whose front a window has dropped are given back as read, and
/// a fault after them is placed in the bytes as read.
#[test]
fn a_region_whose_front_is_dropped_reads_as_it_was_read_7024() {
    let mut text = Vec::new();
    for i in 0..400 {
        text.extend_from_slice(format!("{{\"i\":{i},\"s\":\"").as_bytes());
        text.extend_from_slice(b"\xff\xfe");
        text.extend_from_slice(b"\"}\n");
    }
    text.extend_from_slice(b"[\xff,1 2]\n");
    for &block in &[64usize, 1_000, 1 << 20] {
        assert_same(&text, block);
    }
}

/// A probe that fails after a BOM: the BOM is skipped as a read would skip it, and the documents
/// before the failure are run.
#[test]
fn a_failed_first_read_still_skips_the_bom_7024() {
    let file = tempfile::tempfile().expect("a temp file");
    let mut reader = WindowedFile::from_pipe(
        Rc::new(file),
        b"\xEF\xBB\xBF1\n2\n".to_vec(),
        Some(io::Error::other("gone")),
        16,
        SeenFault::default(),
    );
    let window = reader.next_window().expect("the bytes before it");
    assert_eq!(window.map(|w| w.values.len()), Some(2));
    assert!(reader.next_window().is_err());
}

/// A probe that failed: the bytes before the failure are run, and the failure is returned after them.
#[test]
fn a_failed_first_read_is_returned_after_its_bytes_7024() {
    let file = tempfile::tempfile().expect("a temp file");
    let mut reader = WindowedFile::from_pipe(
        Rc::new(file),
        b"1\n2\n".to_vec(),
        Some(io::Error::other("gone")),
        16,
        SeenFault::default(),
    );
    let window = reader.next_window().expect("the bytes before it");
    assert_eq!(window.map(|w| w.values.len()), Some(2));
    assert!(reader.next_window().is_err());
}
