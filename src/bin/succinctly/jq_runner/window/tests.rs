use super::super::LineCounter;
use super::*;
use std::io::{Seek, Write};

/// What the whole-file route holds of a text: its documents (absolute), the fault, and each
/// document's line.
struct Whole {
    spans: Vec<Span>,
    fault: Option<usize>,
    lines: Vec<usize>,
}

fn whole(text: &[u8]) -> Whole {
    let (spans, fault) = split_json_values(text);
    let mut counter = LineCounter::new(text);
    let lines = spans
        .iter()
        .map(|&(_, end)| counter.read_end_line(end))
        .collect();
    Whole {
        spans,
        fault,
        lines,
    }
}

/// #7688: the switch that has a run read every input whole is any non-empty value but `0`, and
/// the route log's name is the one the fuzz script sets.
#[test]
fn the_whole_file_switch_is_a_non_empty_value_but_zero_7688() {
    use std::ffi::OsStr;
    assert!(!forces_whole_file(None));
    for value in ["", "0"] {
        assert!(!forces_whole_file(Some(OsStr::new(value))), "{value:?}");
    }
    for value in ["1", "true", "yes", "00"] {
        assert!(forces_whole_file(Some(OsStr::new(value))), "{value:?}");
    }
    assert_eq!(WHOLE_FILE_ENV, "SUCCINCTLY_DEBUG_JQ_WHOLE_FILE");
    assert_eq!(ROUTE_LOG_ENV, "SUCCINCTLY_DEBUG_JQ_ROUTE_LOG");
}

/// #7312: a `--seq` file is read a megabyte at a time only when its first byte, from where the run
/// reads it, is an RS: any other stream is handed on at that byte, so a page is all that is read.
/// #7376: the debug-build window knob takes a decimal count of bytes from two `--seq` pages to
/// the real window and refuses everything else, so a test whose small fixture would be read
/// whole on the shipped window fails instead of passing without the route. The unit tests
/// themselves run on the constants: `window_bytes` does not read the variable under `cfg(test)`.
#[test]
fn the_debug_window_knob_takes_a_window_in_range_and_refuses_the_rest_7376() {
    use std::ffi::OsStr;
    assert_eq!(debug_window_bytes(None), Ok(None));
    for (value, bytes) in [
        ("8192", 8192),
        ("65536", 65536),
        ("100000", 100_000),
        ("262144", WINDOW_BYTES),
    ] {
        assert_eq!(
            debug_window_bytes(Some(OsStr::new(value))),
            Ok(Some(bytes)),
            "{value}"
        );
    }
    for value in [
        "",
        "0",
        "1",
        "8191",
        "262145",
        "64k",
        "65536 ",
        " 65536",
        "+65536",
        "-1",
        "0x10000",
        "1e5",
        "99999999999999999999999999",
    ] {
        let refusal = debug_window_bytes(Some(OsStr::new(value))).unwrap_err();
        assert_eq!(
            refusal,
            format!(
                "SUCCINCTLY_DEBUG_JQ_WINDOW_BYTES={value} is not a count of bytes from 8192 to 262144"
            ),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        assert!(debug_window_bytes(Some(OsStr::from_bytes(b"6553\xff"))).is_err());
    }
    assert_eq!(DEBUG_WINDOW_ENV, "SUCCINCTLY_DEBUG_JQ_WINDOW_BYTES");
    // The unit tests' window, and every limit that is a multiple of it, are the shipped ones.
    assert_eq!(window_bytes(), 256 << 10);
    assert_eq!(min_windowed_file_bytes(), 1 << 20);
    assert_eq!(min_windowed_pipe_bytes(), 512 << 10);
    assert_eq!(certifier_copy_limit(), 2 << 20);
    assert_eq!(certifier_keep_bytes(), 512 << 10);
}

fn open(text: &[u8], block: usize) -> WindowedFile {
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(text).expect("written");
    file.rewind().expect("rewound");
    WindowedFile::new(file, text.len() as u64, block)
}

/// What a [`WindowedFile`] of `block` bytes a read gives of `text`, in the same terms, with the
/// largest window it held and the reader itself.
fn windowed(text: &[u8], block: usize) -> (Whole, usize, WindowedFile) {
    let mut reader = open(text, block);
    let mut out = Whole {
        spans: Vec::new(),
        fault: None,
        lines: Vec::new(),
    };
    let mut windows = 0;
    let mut peak = 0;
    while let Some(window) = reader.next_window().expect("reads") {
        windows += 1;
        peak = peak.max(window.raw.len());
        let mut counter = LineCounter::new(window.raw);
        counter.set_lines_before(window.lines_before);
        for &(start, end) in &window.values {
            out.spans.push((window.offset + start, window.offset + end));
            out.lines.push(counter.read_end_line(end));
        }
        if let Some(at) = window.split_error {
            assert!(window.last, "a fault is only reported by the last window");
            out.fault = Some(window.offset + at);
        }
        assert!(
            window.last || window.raw.last() == Some(&b'\n'),
            "a window that is not the last ends at a line break"
        );
    }
    assert!(windows >= 1);
    (out, peak, reader)
}

fn assert_same(text: &[u8], block: usize) {
    let want = whole(text);
    let (got, _, _) = windowed(text, block);
    let shown = String::from_utf8_lossy(text);
    assert_eq!(
        got.spans, want.spans,
        "documents of {shown:?} at block {block}"
    );
    assert_eq!(got.fault, want.fault, "fault of {shown:?} at block {block}");
    assert_eq!(got.lines, want.lines, "lines of {shown:?} at block {block}");
}

const BLOCKS: &[usize] = &[1, 2, 3, 5, 8, 13, 64, 4096];

/// #7412: a file under [`MAX_READ_WHOLE_WINDOWS`] windows whose window ends inside its one document
/// is read on to its end at once, into a buffer of the file's length, as the route that read it
/// whole read it while such a file did not take this route; a longer one is read on in doubling
/// steps, as before. Both give what the file read whole gives.
#[test]
fn a_small_file_of_one_long_document_is_read_on_to_its_end_at_once_7412() {
    let block = 1024;
    let document = |len: usize| {
        let mut text = String::from("[");
        while text.len() + 4 < len {
            text.push_str("1,");
        }
        text.push_str("1]\n");
        text.into_bytes()
    };
    let read_on = |text: &[u8]| {
        let mut reader = open(text, block);
        let values = reader
            .next_window()
            .expect("reads")
            .expect("a window")
            .values;
        assert_eq!(values, vec![(0, text.len() - 1)]);
        assert!(reader.next_window().expect("reads").is_none());
        reader.buf.capacity()
    };
    let small = document(10 * block);
    assert!(small.len() < MAX_READ_WHOLE_WINDOWS * block);
    assert_eq!(read_on(&small), small.len());
    assert_same(&small, block);
    let long = document(20 * block);
    assert!(long.len() > MAX_READ_WHOLE_WINDOWS * block);
    assert_eq!(
        read_on(&long),
        long.len(),
        "final read reserves exact remaining bytes"
    );
    assert_same(&long, block);
}

/// A read that fails part-way through a document is an I/O failure, not a malformed document:
/// the cut text goes out without a fault, and the error follows the last window.
#[test]
fn a_failed_read_is_no_malformed_document() {
    let mut reader = open(b"{\"a\":1}\n{\"a\":", 1000);
    reader.read_more(1000);
    reader.read_error = Some(io::Error::other("injected"));
    let window = reader.next_window().expect("window").expect("a window");
    assert_eq!(window.values, vec![(0, 7)]);
    assert_eq!(window.split_error, None);
    assert!(reader.next_window().is_err(), "then the read's error");
    assert!(reader.next_window().expect("and then done").is_none());
}

#[test]
fn last_line_break_agrees_with_rposition() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for len in [0usize, 1, 63, 64, 65, 127, 128, 129, 1000] {
        for density in [0u64, 1, 5, 50, 1000] {
            for _ in 0..20 {
                let bytes: Vec<u8> = (0..len)
                    .map(|_| {
                        if density > 0 && next() % density == 0 {
                            b'\n'
                        } else {
                            b'a' + (next() % 26) as u8
                        }
                    })
                    .collect();
                assert_eq!(
                    last_line_break(&bytes),
                    bytes.iter().rposition(|&b| b == b'\n'),
                    "{len} bytes, break density 1 in {density}"
                );
            }
        }
    }
}

#[test]
fn windows_give_the_whole_files_documents_and_lines() {
    let texts: &[&[u8]] = &[
        b"{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n",
        b"{\"a\":1}\n{\"a\":2}\n{\"a\":3}",
        b"1\n2\n3\n",
        b"1 2 3\n4 5\n6",
        b"[1,\n2,\n3]\n{\"a\":\n1}\n\"x\"\n",
        b"\n\n  \n{\"a\":1}\n\n\n{\"a\":2}\n  \n",
        b"{\"a\":1}{\"a\":2}\n{\"a\":3} {\"a\":4}\n",
        b"true\nfalse\nnull\n12.5e3\n-0\n",
        b"\"a\"\n\"b\"\n\"c\"",
        b"{\"deep\":[[[[1,2],[3]],[4]],5]}\n[]\n{}\n",
        b"{\"s\":\"\xc3\xa9 \\u00e9 \\\"q\\\" \\\\ \xf0\x9f\x98\x80\"}\n\"\xe2\x82\xac\"\n",
        b"",
        b"\n",
        b"   ",
    ];
    for text in texts {
        for &block in BLOCKS {
            assert_same(text, block);
        }
    }
}

#[test]
fn a_fault_is_reported_as_the_whole_file_reports_it() {
    let texts: &[&[u8]] = &[
        b"{\"a\":1}\n{\"a\":}\n{\"a\":3}\n",
        b"1\n2\n}\n3\n",
        b"1\n2]\n3\n",
        b"1\n2 }\n\n\n",
        b"{\"a\":1}\n[1,2,\n",
        b"{\"a\":1}\n{\"a\":1 xyz}\n{\"b\":2}\n",
        b"{\"a\":1}\n\"unterminated\n{\"b\":2}\n",
        b"{\"a\":1}\n[1,\n2,\n",
        b"nul\n",
        b"12 13x\n",
        b"{\"a\":1}\n\xef\xbb\xbf{\"a\":2}\n",
        b"{\"a\":1}\n[[[[[[\n",
        b"{\"a\":1}\n}\n{\"b\":2}\n}\n",
        b"1\n2\n3\nxyz\n4\n",
    ];
    for text in texts {
        for &block in BLOCKS {
            assert_same(text, block);
        }
    }
}

/// The streams the gate's tests read: `count` plain records of every kind, then `tail`.
fn seq_stream(count: usize, tail: &[u8]) -> Vec<u8> {
    let record = |i: usize| -> String {
        match i % 5 {
            0 => format!("\x1e{{\"id\":{i},\"s\":\"bus\"}}\n"),
            1 => format!("\x1e[{i},\n  \"\\u0041\"]\n"),
            2 => format!("\x1e{i}\n"),
            3 => "\x1enull\n".to_string(),
            _ => "\x1e\"a\"\n\n".to_string(),
        }
    };
    let records: String = (0..count).map(record).collect();
    [records.as_bytes(), tail].concat()
}

/// jq's reader walking `stream` whole, as a run shows it: each warning before the first value
/// that starts after it, and each value with the line jq names for it.
fn walked_shown(stream: &[u8]) -> Vec<String> {
    let sources = vec![(None, stream.to_vec())];
    let mut events: Vec<(usize, String)> = Vec::new();
    let walk = crate::cli::jq_seq_reader::walk_stream_collecting_at(
        &sources,
        false,
        false,
        crate::cli::jq_seq_reader::Tail::Opened,
        &mut |warning, at| events.push((at, warning.to_string())),
    );
    let mut events = events.into_iter().peekable();
    let mut shown = Vec::new();
    for (&(start, end), &(_, line)) in walk.values.iter().zip(&walk.locations) {
        while let Some((_, warning)) = events.next_if(|&(at, _)| at < start) {
            shown.push(warning);
        }
        let text = String::from_utf8_lossy(&stream[start..end]);
        shown.push(format!("{text} at {line}"));
    }
    shown.extend(events.map(|(_, warning)| warning));
    shown
}

/// The windows of `stream` read as a `--seq` pipe is, with a probe of its first `probe` bytes
/// (in blocks of their own with `split`) and reads of `block`, as a run shows them, and whether
/// the gate handed anything on.
fn gated_shown(stream: &[u8], block: usize, probe: usize, split: bool) -> (Vec<String>, bool) {
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(&stream[probe..]).expect("written");
    file.rewind().expect("rewound");
    let slot = SeqTailSlot::default();
    let mut read: std::collections::VecDeque<Vec<u8>> = if split {
        stream[..probe]
            .chunks(block.max(1))
            .map(<[u8]>::to_vec)
            .collect()
    } else {
        std::collections::VecDeque::from([stream[..probe].to_vec()])
    };
    let front = read.pop_front().unwrap_or_default();
    let mut reader =
        WindowedFile::from_seq_pipe(Rc::new(file), front, block, Rc::clone(&slot)).then_reads(read);
    let mut shown = Vec::new();
    while let Some(window) = reader.next_window().expect("reads") {
        let mut counter = LineCounter::new(window.raw);
        counter.set_lines_before(window.lines_before);
        let mut met = window.notes.iter().peekable();
        for &(start, end) in &window.values {
            while let Some((_, line)) = met.next_if(|&&(at, _)| at < start) {
                shown.push(line.clone());
            }
            let text = String::from_utf8_lossy(&window.raw[start..end]);
            shown.push(format!("{text} at {}", counter.read_end_line(end)));
        }
        shown.extend(met.map(|(_, line)| line.clone()));
        assert_eq!(window.split_error, None);
    }
    let handed = slot.borrow_mut().take().is_some();
    (shown, handed)
}

/// #7987 step 8: under the reader model a `--seq` gate hands nothing on. Whatever the stream holds
/// (records that are not plain anywhere in it, bytes before its first RS, a mark, no RS at all, a
/// NUL, invalid UTF-8, an RS inside a string, a truncated last record, long lines of warnings),
/// its windows are the stream as jq's reader reads it whole, whatever the reads' size and
/// wherever a pipe's probe ends: the same values, each on the line jq names for it, and the same
/// warnings among them in the same order.
#[test]
fn a_seq_gate_reads_what_is_not_plain_through_the_model_7987() {
    let edges: [&[u8]; 24] = [
        b"\x1e{\"id\":-1,\"name\":\"cut\n",
        b"\x1en\n",
        b"\x1e1 2\n",
        b"\x1e} 5\n\x1e[1,]\n",
        b"\x1e12.5\x1e\"x\"\n",
        b"\x1e\x1e\x1e\n",
        b"\x1e\"a\" [1,\n2] {\"k\":null}\n",
        b"\x1enan\n",
        b"\x1e\"tab\there\"\n",
        b"\x1e\"\xff\"\n",
        b"\x1e1\"bu\"\n\x1en\n",
        b"\x1e[1,2]",
        b"\x1e\n\n\x1etrue false\n",
        b"\x1e{\"a\":[1,{\"b\":2}]}}\n",
        b"garbage line\n",
        b"\x1e\x00\n",
        b"\x1e[1,\x002]\n",
        b"\x1e\"a\x1eb\"\n",
        b"\x1e\xff\xfe\n",
        b"\x1e\xef\xbb\xbf1\n",
        b"\x1e12",
        b"\x1e\"open",
        b"\x1e[1,\n2,\n3]\n",
        b"\n\n",
    ];
    let long_warnings = [b"\x1e".as_slice(), &[b'}'; 3000], b"\n"].concat();
    let long_value = [b"\x1e[\"".as_slice(), &[b'x'; 9000], b"\"]\n"].concat();
    let mut streams: Vec<Vec<u8>> = Vec::new();
    for (n, edge) in edges.iter().enumerate() {
        let next = edges[(n + 7) % edges.len()];
        streams.push([*edge, seq_stream(7, b"").as_slice()].concat());
        streams.push(seq_stream(
            3,
            &[*edge, seq_stream(4, next).as_slice()].concat(),
        ));
        streams.push(seq_stream(5, edge));
    }
    for front in [b"x\n".as_slice(), b"\xef\xbb\xbf", b"\xef\xbb", b"\n", b" "] {
        streams.push([front, seq_stream(9, b"").as_slice()].concat());
    }
    streams.push(b"[1,2]\n".repeat(400));
    streams.push(b"\"a\x1e1\n".repeat(100));
    streams.push(seq_stream(
        4,
        &[long_warnings.as_slice(), &seq_stream(4, b"")].concat(),
    ));
    streams.push(seq_stream(
        4,
        &[long_value.as_slice(), b"\x1e}\n", &seq_stream(4, b"")].concat(),
    ));
    streams.push(b"\x1e\"\xff\"\n\x1e1\n".repeat(500));
    let mut checked = 0;
    for stream in &streams {
        let want = walked_shown(stream);
        for block in [1usize, 7, 64, 4096] {
            for (probe, split) in [(0, false), (stream.len() / 2, true), (stream.len(), false)] {
                let (shown, handed) = gated_shown(stream, block, probe, split);
                let case = format!(
                    "{:?} ({} bytes), block {block}, probe {probe}",
                    String::from_utf8_lossy(&stream[..stream.len().min(200)]),
                    stream.len()
                );
                assert!(!handed, "{case}");
                assert_eq!(shown, want, "{case}");
                checked += 1;
            }
        }
    }
    assert!(checked > 800, "{checked}");
}

/// #7341: stretches that warn a lot end their window once [`MAX_QUEUED_NOTES`] warnings wait, at
/// the plain record after the stretch, and the windows go on from there: whatever the reads' size,
/// the stream read whole in one (where the cut window is not the last though the stream is read to
/// its end) among them, the windows give every value on its line and every warning in order, and
/// none waits for more than a window's worth.
#[test]
fn warnings_end_a_window_once_enough_wait_7341() {
    let stretch = [b"\x1e".as_slice(), &[b'}'; 1000], b"\n\x1e1\n"].concat();
    // Enough stretches for three windows' worth of warnings and some.
    let stretches = 3 * MAX_QUEUED_NOTES / 1000 + 5;
    let stream = [seq_stream(3, b"").as_slice(), &stretch.repeat(stretches)].concat();
    // jq's reader walking the stream whole: its values, each value's line, and its warnings.
    let mut warned = Vec::new();
    let walk = crate::cli::jq_seq_reader::walk_stream_collecting_at(
        &[(None, stream.clone())],
        false,
        false,
        crate::cli::jq_seq_reader::Tail::Opened,
        &mut |warning, _| warned.push(warning.to_string()),
    );
    assert_eq!(warned.len(), stretches * 1000);
    let want_lines: Vec<usize> = walk.locations.iter().map(|&(_, line)| line).collect();
    for block in [1 << 20, 4096, 997] {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&stream).expect("written");
        file.rewind().expect("rewound");
        let slot = SeqTailSlot::default();
        let mut reader =
            WindowedFile::from_seq_pipe(Rc::new(file), Vec::new(), block, Rc::clone(&slot));
        let (mut spans, mut lines, mut notes, mut windows) =
            (Vec::new(), Vec::new(), Vec::new(), 0);
        while let Some(window) = reader.next_window().expect("reads") {
            windows += 1;
            assert!(
                window.notes.len() < MAX_QUEUED_NOTES + 1000,
                "{} warnings in one window, block {block}",
                window.notes.len()
            );
            let mut counter = LineCounter::new(window.raw);
            counter.set_lines_before(window.lines_before);
            for &(start, end) in &window.values {
                spans.push((window.offset + start, window.offset + end));
                lines.push(counter.read_end_line(end));
            }
            notes.extend(window.notes.iter().map(|(_, line)| line.clone()));
        }
        assert_eq!(
            (&spans, &lines),
            (&walk.values, &want_lines),
            "block {block}"
        );
        assert_eq!(notes, warned, "block {block}");
        assert!(windows >= 3, "block {block}: {windows} windows");
        assert!(slot.borrow().is_none(), "block {block}");
    }
}

/// #7277: a `--seq` pipe's probe is handed out a block of records at a time from the buffer it was
/// read into, where a block read onto it doubled the buffer and made one window of the probe and a
/// block. A record longer than a block is a window of its own; the documents and lines are those of
/// the records read whole.
#[test]
fn a_seq_pipes_probe_is_handed_out_a_block_at_a_time_7277() {
    let block = 1_000;
    let short = |i: usize| format!("\x1e{{\"id\":{i},\"s\":\"bus\"}}\n");
    let long = format!("\x1e[{}0]\n", "1,\n".repeat(700));
    let mut stream = String::new();
    for i in 0..400 {
        stream.push_str(&short(i));
        if i == 60 {
            stream.push_str(&long);
        }
    }
    let stream = stream.into_bytes();
    let mut blanked = stream.clone();
    blank_rs_bytes(&mut blanked);
    let want = whole(&blanked);
    let front = 4 * block;
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(&stream[front..]).expect("written");
    file.rewind().expect("rewound");
    let probe = stream[..front].to_vec();
    let capacity = probe.capacity();
    let mut reader =
        WindowedFile::from_seq_pipe(Rc::new(file), probe, block, SeqTailSlot::default());
    let (mut spans, mut peak) = (Vec::new(), 0);
    while let Some(window) = reader.next_window().expect("reads") {
        peak = peak.max(window.raw.len());
        spans.extend(
            window
                .values
                .iter()
                .map(|&(start, end)| (window.offset + start, window.offset + end)),
        );
    }
    assert_eq!(spans, want.spans);
    // The long record and the short one kept before it; every other window is about a block.
    assert!(peak <= long.len() + block, "window of {peak}");
    assert_eq!(reader.buf.capacity(), capacity, "grown");
}

/// #7082: a window of a `--seq` stream reads each RS as a space, whatever the window, and nothing
/// else moves: the documents and lines are those of the stream with its RS bytes blanked.
#[test]
fn rs_bytes_read_as_spaces_and_nothing_moves_7082() {
    let mut text = Vec::new();
    for n in 0..300 {
        text.push(0x1e);
        text.extend_from_slice(format!("{{\"n\":{n}}}\n").as_bytes());
    }
    let blanked: Vec<u8> = text
        .iter()
        .map(|&b| if b == 0x1e { b' ' } else { b })
        .collect();
    let want = whole(&blanked);
    for &block in BLOCKS {
        // The reader the run uses, which opens each file's `WindowedFile` itself.
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&text).expect("written");
        file.rewind().expect("rewound");
        let mut reader =
            WindowedFiles::new(vec![(Rc::new(file), text.len() as u64)], block).blanking_rs();
        let (mut spans, mut seen) = (Vec::new(), Vec::new());
        while let Some((_, window)) = reader.next_window().expect("reads") {
            assert!(!window.raw.contains(&0x1e), "block {block}");
            for &(s, e) in &window.values {
                spans.push((window.offset + s, window.offset + e));
                seen.push(window.raw[s..e].to_vec());
            }
        }
        assert_eq!(spans, want.spans, "block {block}");
        assert_eq!(seen.len(), 300);
        assert_eq!(seen[7], b"{\"n\":7}", "block {block}");
    }
}

/// #7082: the prepass holds no more than a bounded part of a record. One that is longer is turned
/// down, though it is a record, and the whole-file route reads it; a stream that opens an RS and
/// never closes it is not read into memory to be told so.
#[cfg(unix)]
#[test]
fn the_seq_prepass_turns_down_a_record_it_would_hold_whole_7082() {
    let framed = |spaces: usize| {
        let mut text = vec![0x1e];
        text.extend(std::iter::repeat_n(b' ', spaces));
        text.extend_from_slice(b"{}\n");
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&text).expect("written");
        let len = text.len() as u64;
        Reread::new(&file, 0, len, PathBuf::new()).expect("a reread")
    };
    assert!(framed(1 << 20).is_plain_seq_records());
    assert!(framed(MAX_PENDING_RECORD - 1000).is_plain_seq_records());
    assert!(!framed(MAX_PENDING_RECORD + 1000).is_plain_seq_records());
}

/// #7082: a fault in a `--seq` stream is worded over the stream the run read, RS bytes as spaces, and a
/// file shorter than it was when opened is no stream of records.
#[cfg(unix)]
#[test]
fn the_reread_words_a_seq_stream_with_its_rs_as_spaces_7082() {
    let text = b"\x1e{\"a\":1}\n\x1e}\n";
    let reread = |len: u64| {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(text).expect("written");
        Reread::new(&file, 0, len, PathBuf::new()).expect("a reread")
    };
    let plain = reread(text.len() as u64);
    let seq = reread(text.len() as u64);
    seq.blank_rs();
    let blanked: Vec<u8> = text
        .iter()
        .map(|&b| if b == 0x1e { b' ' } else { b })
        .collect();
    let want = succinctly::jq::jq_stream_fault(std::iter::once(blanked), 1, 0);
    assert!(want.is_some(), "the stray `}}` is a fault");
    assert_eq!(seq.stream_fault(), want);
    assert_ne!(plain.stream_fault(), want, "the RS bytes are not JSON");
    // A file that is shorter than the length it had when it was opened.
    assert!(!reread(text.len() as u64 + 10).is_plain_seq_records());
}

/// #7218: the prepass vouches for several files when each is plain records ending in an LF, and for
/// none when one is not: no RS to start, a cut-short record, no final LF, an empty file, or a file the
/// run opens by its path.
#[cfg(unix)]
#[test]
fn the_seq_prepass_vouches_for_several_files_when_each_is_plain_7218() {
    let open = |text: &[u8]| {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(text).expect("written");
        (Rc::new(file), text.len() as u64)
    };
    let plain: &[u8] = b"\x1e{\"a\":1}\n";
    let many = |texts: &[&[u8]]| {
        let files: Vec<_> = texts.iter().map(|text| open(text)).collect();
        Reread::new_many(&files).is_plain_seq_records()
    };
    assert!(many(&[plain]));
    assert!(many(&[plain, plain]));
    assert!(many(&[plain, b"\x1e1\n\x1e[2]\n", plain]));
    for bad in [
        &b"{\"a\":1}\n"[..],          // no RS to start
        b"\x1e{\"a\":1}",             // no final LF
        b"\x1e{\"a\":\n",             // a cut-short record that ends in an LF
        b"\x1e{\"a\":1}\n\x1e{\"b\"", // a record cut short at the end
        b"",                          // no bytes
    ] {
        assert!(!many(&[plain, bad]), "{bad:?} second");
        assert!(!many(&[bad, plain]), "{bad:?} first");
    }
    assert!(!Reread::new_many(&[]).is_plain_seq_records());
    let named = Rc::new(NamedFile::new(PathBuf::from("/nonexistent")));
    assert!(!Reread::new_named(&[named]).is_plain_seq_records());
}

#[test]
fn a_leading_bom_is_skipped_and_a_later_one_is_not() {
    let mut text = b"\xef\xbb\xbf".to_vec();
    text.extend_from_slice(b"{\"a\":1}\n{\"a\":2}\n");
    let want = whole(&text[3..]);
    for &block in BLOCKS {
        let (got, _, _) = windowed(&text, block);
        let shifted: Vec<Span> = want.spans.iter().map(|&(s, e)| (s + 3, e + 3)).collect();
        assert_eq!(got.spans, shifted, "block {block}");
        assert_eq!(got.lines, want.lines, "block {block}");
    }
}

#[test]
fn invalid_utf8_is_substituted_as_the_whole_file_is() {
    // The substitution is per line, so windows agree with it whole.
    let text: &[u8] =
        b"{\"a\":\"x\xffy\"}\n{\"a\":\"\xc3\xa9\"}\n{\"a\":\"\xe2\x82\"}\n{\"b\":1}\n";
    let want_text = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(text);
    let want = whole(want_text.as_bytes());
    for &block in BLOCKS {
        let mut reader = open(text, block);
        let mut spans = Vec::new();
        let mut documents = Vec::new();
        while let Some(window) = reader.next_window().expect("reads") {
            for &(s, e) in &window.values {
                spans.push((window.offset + s, window.offset + e));
                documents.push(window.raw[s..e].to_vec());
            }
        }
        assert!(reader.substituted, "block {block}");
        assert_eq!(spans, want.spans, "block {block}");
        let expected: Vec<&[u8]> = want
            .spans
            .iter()
            .map(|&(s, e)| &want_text.as_bytes()[s..e])
            .collect();
        assert_eq!(
            documents.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            expected,
            "block {block}"
        );
    }
}

#[test]
fn a_long_line_and_a_big_document_are_found_whole() {
    let line = format!(
        "[{}]\n",
        (0..5000)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let mut text = line.clone().into_bytes();
    text.extend_from_slice(b"{\"a\":1}\n");
    text.extend_from_slice(line.as_bytes());
    for &block in &[1usize, 7, 64, 1000, 8192] {
        assert_same(&text, block);
    }
    // One line holding many documents.
    let many: String = (0..2000)
        .map(|n| format!("{{\"n\":{n}}}"))
        .collect::<Vec<_>>()
        .join(" ");
    for &block in &[1usize, 7, 64, 1000] {
        assert_same(many.as_bytes(), block);
    }
}

#[test]
fn a_window_holds_a_bounded_part_of_the_file() {
    let text: String = (0..20_000).map(|n| format!("{{\"n\":{n}}}\n")).collect();
    let (got, peak, _) = windowed(text.as_bytes(), 4096);
    assert_eq!(got.spans.len(), 20_000);
    assert!(
        peak < 4096 * 3,
        "the largest window ({peak} bytes) stays near the block, not the {} byte file",
        text.len()
    );
}

/// A file with no line break, or only one at the end, is searched for breaks in a linear amount
/// of work (the first version searched everything read so far after every read, which made a
/// 100 MB minified document 3.7 times slower than reading it whole).
#[test]
fn a_file_with_few_line_breaks_is_searched_once() {
    let one_line = format!(
        "{{\"users\":[{}]}}",
        (0..40_000)
            .map(|n| format!("{{\"id\":{n},\"name\":\"user {n}\"}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    for text in [one_line.clone(), format!("{one_line}\n")] {
        let (got, _, reader) = windowed(text.as_bytes(), 1024);
        assert_eq!(got.spans.len(), 1);
        assert!(
            reader.break_search_bytes <= 2 * text.len(),
            "{} bytes searched for line breaks in a {} byte file",
            reader.break_search_bytes,
            text.len()
        );
    }
}

/// Several documents each bigger than half a window: the reader keeps the one it is finding and
/// not the ones behind it (the first version held the last complete one back whatever its kind).
#[test]
fn documents_bigger_than_half_a_block_do_not_pile_up() {
    let doc = format!("[{}]\n", vec!["12345"; 5000].join(","));
    let text = doc.repeat(12);
    let (got, peak, _) = windowed(text.as_bytes(), doc.len() / 2 + 1);
    assert_eq!(got.spans.len(), 12);
    assert!(
        peak <= doc.len() * 3,
        "the largest window ({peak} bytes) holds about {} documents of {} bytes",
        peak / doc.len(),
        doc.len()
    );
}

/// A fault at a byte no container or string starts at is reported where it is, without reading on
/// to the end of the file (a stray `}` early in a big file used to read all of it).
#[test]
fn a_fault_no_later_byte_can_change_is_reported_at_once() {
    let mut text = String::new();
    for n in 0..50 {
        text.push_str(&format!("{{\"n\":{n}}}\n"));
    }
    text.push_str("}\n");
    text.push_str(&"{\"n\":1}\n".repeat(200_000));
    let (got, _, reader) = windowed(text.as_bytes(), 4096);
    assert_eq!(got.spans.len(), 50);
    assert!(got.fault.is_some());
    assert!(
        reader.bytes_read < 64 * 1024,
        "{} bytes read of {} to find a stray bracket on line 51",
        reader.bytes_read,
        text.len()
    );
    // A bare token the fault's own byte completes is left to the caller.
    let (got, _, _) = windowed(b"1\n2\n3}\n4\n", 3);
    let want = whole(b"1\n2\n3}\n4\n");
    assert_eq!((got.spans, got.fault), (want.spans, want.fault));
}

/// The documents a [`WindowedFile`] of `block` bytes a read gives of a file that held `before` when it
/// was opened (its length then) and `appended` after that, with the reads stopping at that length
/// when `stop_at_len`; and the bytes it read.
fn grown(before: &[u8], appended: &[u8], block: usize, stop_at_len: bool) -> (Vec<String>, u64) {
    let named = tempfile::NamedTempFile::new().expect("a temp file");
    std::fs::write(named.path(), before).expect("written");
    let file = File::open(named.path()).expect("opens");
    let mut reader = WindowedFile::new(file, before.len() as u64, block);
    reader.stop_at_len = stop_at_len;
    let mut appender = std::fs::OpenOptions::new()
        .append(true)
        .open(named.path())
        .expect("opens to append");
    appender.write_all(appended).expect("grown");
    let mut documents = Vec::new();
    while let Some(window) = reader.next_window().expect("reads") {
        assert!(window.split_error.is_none(), "no fault");
        for &(start, end) in &window.values {
            documents.push(String::from_utf8_lossy(&window.raw[start..end]).into_owned());
        }
    }
    (documents, reader.bytes_read)
}

/// #7446: a file that grows while it is read is read on past the length it had when it was opened, to
/// the end it has when the reads get there, as jq's reader reads it: the lines a writer appended, and
/// a last document that was cut short then and completed after, whatever the block. A `--seq` file,
/// vouched for up to that length, stops there ([`WindowedFile::stop_at_len`]).
#[test]
fn a_file_that_grows_is_read_to_the_end_it_has_then_7446() {
    let all = |n: usize| (1..=n).map(|i| i.to_string()).collect::<Vec<_>>();
    for block in [1, 2, 4, 6, 7, 64, 4096] {
        let (documents, read) = grown(b"1\n2\n3\n", b"4\n5\n", block, false);
        assert_eq!(documents, all(5), "block {block}");
        assert_eq!(read, 10, "block {block}");
        let (documents, read) = grown(b"1\n2\n[3,", b"4]\n5\n", block, false);
        assert_eq!(documents, ["1", "2", "[3,4]", "5"], "block {block}");
        assert_eq!(read, 12, "block {block}");
        // A file nothing was appended to reads as it always did.
        let (documents, read) = grown(b"1\n2\n3\n", b"", block, false);
        assert_eq!(documents, all(3), "block {block}");
        assert_eq!(read, 6, "block {block}");
        let (documents, read) = grown(b"1\n2\n3\n", b"4\n5\n", block, true);
        assert_eq!(documents, all(3), "block {block}");
        assert_eq!(read, 6, "block {block}");
    }
    // Much more than was there when it was opened, read a block at a time past it.
    let more: String = (4..=2000).map(|i| format!("{i}\n")).collect();
    let (documents, _) = grown(b"1\n2\n3\n", more.as_bytes(), 64, false);
    assert_eq!(documents, all(2000));
}

/// #7446: a file cut short while it is read ends where the reads find its end, short of the length it
/// had when it was opened, with no fault for what is gone.
#[test]
fn a_file_cut_short_while_it_is_read_ends_there_7446() {
    let named = tempfile::NamedTempFile::new().expect("a temp file");
    std::fs::write(named.path(), b"1\n2\n3\n4\n5\n").expect("written");
    let file = File::open(named.path()).expect("opens");
    let mut reader = WindowedFile::new(file, 10, 4);
    let first = reader.next_window().expect("reads").expect("a window");
    assert_eq!(first.values.len(), 2);
    std::fs::OpenOptions::new()
        .write(true)
        .open(named.path())
        .and_then(|file| file.set_len(6))
        .expect("cut short");
    let mut documents = 2;
    while let Some(window) = reader.next_window().expect("reads") {
        assert!(window.split_error.is_none());
        documents += window.values.len();
    }
    assert_eq!(documents, 3);
}

/// A read that fails is returned after the window the bytes before it make.
#[cfg(unix)]
/// A reader that gives its bytes, then fails.
struct Failing(io::Cursor<Vec<u8>>);

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf)? {
            0 => Err(io::Error::other("boom")),
            n => Ok(n),
        }
    }
}

/// #7023: the windows of a source are its lines, whole, in order, for any block and any length.
#[test]
fn line_windows_hand_out_the_sources_lines_whole() {
    let texts: [&[u8]; 6] = [
        b"",
        b"a",
        b"a\n",
        b"\n\n\n",
        b"one\ntwo\n\nthree",
        b"a long line with no break at all, then\nshort\n",
    ];
    for text in texts {
        for block in [1, 2, 3, 7, 64] {
            for known in [true, false] {
                let mut windows = LineWindows::new(
                    Box::new(io::Cursor::new(text.to_vec())),
                    known.then_some(text.len() as u64),
                    block,
                    Vec::new(),
                );
                let mut all = Vec::new();
                while let Some(window) = windows.next_window(None, |_| panic!("no error")) {
                    assert_ne!(window.len(), 0);
                    let ends_at_break = window.last() == Some(&b'\n');
                    all.extend_from_slice(&window);
                    // Every window but the last ends at a line break.
                    assert!(ends_at_break || windows.finished(), "{text:?} {block}");
                }
                assert_eq!(all, text, "{text:?} block {block} known {known}");
                assert!(windows.finished());
            }
        }
    }
}

/// #7023: bytes carried in come first, `take_rest` is everything left, and a file that is
/// shorter than it was ends at what it held.
#[test]
fn line_windows_carry_and_take_the_rest() {
    let mut windows = LineWindows::new(
        Box::new(io::Cursor::new(b"cd\nef\ngh".to_vec())),
        None,
        2,
        b"ab".to_vec(),
    );
    // The first read has no line break, so the second asks for twice as much.
    assert_eq!(
        windows.next_window(None, |_| ()),
        Some(b"abcd\nef\n".to_vec())
    );
    assert!(!windows.finished());
    assert_eq!(windows.take_rest(|_| ()), b"gh".to_vec());
    assert!(windows.finished());
    let mut shrunk = LineWindows::new(
        Box::new(io::Cursor::new(b"x\ny\n".to_vec())),
        Some(99),
        3,
        Vec::new(),
    );
    assert_eq!(shrunk.next_window(None, |_| ()), Some(b"x\n".to_vec()));
    assert_eq!(shrunk.next_window(None, |_| ()), Some(b"y\n".to_vec()));
    assert_eq!(shrunk.next_window(None, |_| ()), None);
    assert!(shrunk.finished());
}

/// #7323: the window a pipe's probe makes is the probe's own buffer, not a copy of it, so the probe
/// is not held twice. A window read onto text ([`LineWindows::next_window_after`]) is still the
/// text's buffer.
#[test]
fn a_carried_front_is_the_windows_buffer_not_a_copy_7323() {
    let probe = b"a\nbc\nd".to_vec();
    let at = probe.as_ptr();
    let mut windows = LineWindows::new(
        Box::new(io::Cursor::new(b"ef\ngh\n".to_vec())),
        None,
        4,
        probe,
    );
    let window = windows
        .next_window(None, |_| ())
        .expect("the probe is a window");
    assert_eq!(window, b"a\nbc\n");
    assert_eq!(window.as_ptr(), at, "the probe was copied");
    let text = Vec::with_capacity(64);
    let at = text.as_ptr();
    let window = windows
        .next_window_after(None, text, |_| ())
        .expect("the rest is a window");
    assert_eq!(window, b"def\n");
    assert_eq!(window.as_ptr(), at, "the window was not read onto the text");
}

/// #7024: bytes carried in that make a window already (a pipe's probe) are handed out as one, up to
/// their last line break, before anything more is read: the probe is not grown by a block. The rest
/// of the source follows, its first window led by what the probe held past that line break.
#[test]
fn a_carried_front_that_makes_a_window_is_handed_out_unread_7024() {
    struct Counted(io::Cursor<Vec<u8>>, Rc<std::cell::Cell<usize>>);
    impl io::Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1.set(self.1.get() + 1);
            self.0.read(buf)
        }
    }
    let reads = Rc::new(std::cell::Cell::new(0));
    let mut windows = LineWindows::new(
        Box::new(Counted(
            io::Cursor::new(b"ef\ngh\n".to_vec()),
            Rc::clone(&reads),
        )),
        None,
        4,
        b"a\nbc\nd".to_vec(),
    );
    assert_eq!(windows.next_window(None, |_| ()), Some(b"a\nbc\n".to_vec()));
    assert_eq!(reads.get(), 0, "the front is a window without a read");
    let mut rest = Vec::new();
    while let Some(window) = windows.next_window(None, |_| ()) {
        rest.extend(window);
    }
    assert_eq!(rest, b"def\ngh\n".to_vec());
    // A front shorter than a block, or with no line break, is read on as before.
    let mut short = LineWindows::new(
        Box::new(io::Cursor::new(b"y\n".to_vec())),
        None,
        8,
        b"x\n".to_vec(),
    );
    assert_eq!(short.next_window(None, |_| ()), Some(b"x\ny\n".to_vec()));
}

/// #7264: the first window of a source started on a few KiB reads no more than the rest of the
/// front, and the windows after it are the block's again; the lines are the same either way.
#[test]
fn the_first_window_reads_no_more_than_it_was_asked_to_7264() {
    let text: Vec<u8> = (0..40)
        .flat_map(|n| format!("{n:07}\n").into_bytes())
        .collect();
    let windows = |first: Option<usize>| {
        let mut w = LineWindows::new(
            Box::new(io::Cursor::new(text.clone())),
            Some(text.len() as u64),
            64,
            Vec::new(),
        );
        if let Some(first) = first {
            w = w.with_first_window(first);
        }
        std::iter::from_fn(|| w.next_window(Some(1000), |_| ())).collect::<Vec<_>>()
    };
    let plain = windows(None);
    let small = windows(Some(16));
    assert_eq!(plain.len(), 1, "one window of the 320 bytes");
    assert_eq!(
        small[0],
        text[..16].to_vec(),
        "the first stops at its 16 bytes"
    );
    assert!(small.len() >= 2, "{} windows", small.len());
    assert_eq!(small.concat(), plain.concat(), "the same lines");
}

/// #7264: a window read onto a text is that text and the window, cut where the window alone would
/// be; a read that fails keeps the text whole and drops only the line it cut; no window hands the
/// text back.
#[test]
fn a_window_read_onto_a_text_is_the_text_and_the_window_7264() {
    let text: Vec<u8> = (0..40)
        .flat_map(|n| format!("{n:07}\n").into_bytes())
        .collect();
    let source = || {
        LineWindows::new(
            Box::new(io::Cursor::new(text.clone())),
            None,
            20,
            b"carried\n".to_vec(),
        )
    };
    let mut alone = source();
    let mut onto = source();
    let prefix = b"no newline at the end of the text".to_vec();
    loop {
        let window = alone.next_window(None, |_| ());
        let after = onto.next_window_after(None, prefix.clone(), |_| ());
        match (window, after) {
            (Some(window), Ok(after)) => {
                assert_eq!(after, [prefix.as_slice(), &window].concat());
            }
            (None, Err(back)) => {
                assert_eq!(back, prefix);
                break;
            }
            (window, after) => panic!("{window:?} against {after:?}"),
        }
    }
    let mut failing = LineWindows::new(
        Box::new(Failing(io::Cursor::new(b"a\nb\ncut".to_vec()))),
        None,
        64,
        Vec::new(),
    );
    let mut reported = 0;
    let kept = failing.next_window_after(None, b"head".to_vec(), |_| reported += 1);
    assert_eq!(kept, Ok(b"heada\nb\n".to_vec()));
    assert_eq!(reported, 1);
    let mut no_newline = LineWindows::new(
        Box::new(Failing(io::Cursor::new(b"cut".to_vec()))),
        None,
        64,
        Vec::new(),
    );
    assert_eq!(
        no_newline.next_window_after(None, b"x\ny".to_vec(), |_| ()),
        Err(b"x\ny".to_vec()),
        "the text's own line break is not the window's"
    );
}

/// #7023: a read that fails ends the source with the lines before it, and the line it cut is not
/// handed out as if it were whole; the failure is reported once.
#[test]
fn line_windows_drop_the_line_a_failed_read_cut() {
    let mut windows = LineWindows::new(
        Box::new(Failing(io::Cursor::new(b"a\nb\ncut".to_vec()))),
        None,
        64,
        Vec::new(),
    );
    let mut reported = 0;
    let first = windows.next_window(None, |_| reported += 1);
    assert_eq!(first, Some(b"a\nb\n".to_vec()));
    assert_eq!(reported, 1);
    assert_eq!(windows.next_window(None, |_| reported += 1), None);
    assert_eq!(reported, 1);
}

#[test]
fn a_failed_read_is_reported_after_the_documents_before_it() {
    // A directory opens and fails to read: no bytes, and the error comes after the one window.
    let dir = tempfile::tempdir().expect("tempdir");
    let file = File::open(dir.path()).expect("a directory opens");
    let mut reader = WindowedFile::new(file, 4096, 1024);
    let window = reader
        .next_window()
        .expect("the held bytes first")
        .expect("a window");
    assert_eq!(window.values, Vec::<Span>::new());
    assert!(reader.next_window().is_err(), "then the read's error");
    assert!(reader.next_window().expect("and then done").is_none());
}

/// The fault is worded from the file the run read, whatever happened to the path since.
#[cfg(unix)]
#[test]
fn the_fault_is_worded_from_the_handle_not_the_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("log.json");
    std::fs::write(&path, b"{\"a\":1}\n{\"a\":2}\n}\n{\"a\":3}\n").expect("written");
    let file = File::open(&path).expect("opens");
    let len = file.metadata().expect("metadata").len();
    let reread = Reread::new(&file, 0, len, path.clone()).expect("dup");
    let want = "Unmatched '}' at line 3, column 1";
    assert_eq!(reread.stream_fault().as_deref(), Some(want));
    // Rotated: another file at the path, and the old one deleted.
    let other = dir.path().join("other.json");
    std::fs::write(&other, b"1\n2\n3\n").expect("written");
    std::fs::rename(&other, &path).expect("replaced");
    assert_eq!(reread.stream_fault().as_deref(), Some(want));
    // A BOM at the front is skipped, as the run skips it.
    let bom = dir.path().join("bom.json");
    std::fs::write(&bom, b"\xef\xbb\xbf1\n}\n").expect("written");
    let file = File::open(&bom).expect("opens");
    let reread = Reread::new(&file, 0, 7, bom).expect("dup");
    assert_eq!(
        reread.stream_fault().as_deref(),
        Some("Unmatched '}' at line 2, column 1")
    );
}

#[test]
fn a_stream_of_many_shapes_agrees_at_every_block() {
    // A fixed pseudo-random mix of documents, blank lines and white space, with and without a
    // final line break, and with a fault added to some, over ASCII, multi-byte text and escapes.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..60 {
        let mut text = String::new();
        for _ in 0..(5 + next() % 40) {
            match next() % 12 {
                0 => text.push_str("{\"a\":[1,2,{\"b\":null}]}\n"),
                1 => text.push_str("[1,\n 2,\n 3]\n"),
                2 => text.push_str("\"str\" 12 true\n"),
                3 => text.push_str("\n\n"),
                4 => text.push_str("   {} []  \n"),
                5 => text.push_str("-1.5e-3\n"),
                6 => text.push_str("{\"k\":\"v\"}{\"k\":\"w\"}\n"),
                7 => text.push_str("null\n"),
                8 => text.push_str("{\"s\":\"caf\u{e9} \u{20ac} \u{1f600}\"}\n"),
                9 => text.push_str("{\"e\":\"a\\\"b\\\\c\\u00e9\\n\"}\n"),
                10 => text.push_str("\"\u{4e2d}\u{6587}\"\n"),
                _ => text.push_str("{\"deep\":{\"x\":[[]]}}\n"),
            }
        }
        if round % 4 == 1 {
            text.pop();
        }
        if round % 5 == 2 {
            text.push_str("}\n");
        }
        if round % 7 == 3 {
            text.push_str("[1,\n");
        }
        if round % 11 == 4 {
            text.push_str("12x\n{\"after\":1}\n");
        }
        for &block in &[1usize, 3, 7, 16, 100, 1 << 20] {
            assert_same(text.as_bytes(), block);
        }
    }
}

/// #9856: `--seq` streams with long `WaitingForRs` stretches drop them in O(1) memory without
/// growing `buf` to the file size and match `walked_shown` exactly.
#[test]
fn seq_waiting_for_rs_drops_in_bounded_memory_9856() {
    let block = 16 << 10;
    let a = |n| vec![b'a'; n];
    let cases: [(&str, Vec<u8>); 6] = [
        ("single_no_rs", a(200_000)),
        ("multi_no_rs", b"{\"id\":1}\n".repeat(25_000)),
        (
            "bom_no_rs",
            [b"\xef\xbb\xbf".as_slice(), &a(200_000)].concat(),
        ),
        (
            "single_late_rs",
            [a(36 * 4095 + 1234), b"\x1e{\"a\":1}\n".to_vec()].concat(),
        ),
        (
            "multi_late_rs",
            [b"skip\n".repeat(40_000), b"tail\x1e[1,2]\n".to_vec()].concat(),
        ),
        (
            "fgets_boundary",
            [a(36 * 4095 + 4080), b"\x1e{\"a\":1}          \n".to_vec()].concat(),
        ),
    ];
    for (name, stream) in &cases {
        let want = walked_shown(stream);
        for probe in [0usize, 3 * block] {
            let mut file = tempfile::tempfile().expect("temp file");
            file.write_all(&stream[probe..]).expect("write");
            file.rewind().expect("rewind");
            let slot = SeqTailSlot::default();
            let mut reader = WindowedFile::from_seq_pipe(
                Rc::new(file),
                stream[..probe].to_vec(),
                block,
                Rc::clone(&slot),
            );
            let (mut shown, mut max_cap) = (Vec::new(), 0usize);
            while let Some(w) = reader.next_window().expect("reads") {
                let mut counter = LineCounter::new(w.raw);
                counter.set_lines_before(w.lines_before);
                let mut met = w.notes.iter().peekable();
                for &(s, e) in &w.values {
                    while let Some((_, l)) = met.next_if(|&&(at, _)| at < s) {
                        shown.push(l.clone());
                    }
                    shown.push(format!(
                        "{} at {}",
                        String::from_utf8_lossy(&w.raw[s..e]),
                        counter.read_end_line(e)
                    ));
                }
                shown.extend(met.map(|(_, l)| l.clone()));
                assert_eq!(w.split_error, None, "{name} probe={probe}");
                max_cap = max_cap.max(reader.buf.capacity());
            }
            assert!(slot.borrow().is_none(), "{name} probe={probe}");
            assert_eq!(shown, want, "{name} probe={probe}");
            let limit = probe.max(block) * 3;
            assert!(
                max_cap.max(reader.buf.capacity()) <= limit,
                "{name} probe={probe}"
            );
        }
    }
}
