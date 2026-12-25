use super::super::{
    bare_token_lost_to_fault, first_with_bytes_is_a_cut_bom, parse_error_line_after,
    stitch_json_file_seams, strip_leading_json_bom, utf8_lossy_document, LineCounter,
};
use super::*;
use std::io::{Seek, Write};

/// What a run over the files sees: each document with the file it is read in and its line, the
/// seam of each file, and the first fault with its file and line.
#[derive(Debug, PartialEq)]
struct Run {
    docs: Vec<(usize, Vec<u8>, usize)>,
    seams: Vec<Seam>,
    fault: Option<(usize, usize)>,
}

/// The seam in the terms a reader of it can tell apart: without `lead` (#7569) and `raw_ends`, which the whole-file route
/// sets for any substituted file and the windows for one whose front was substituted, and with the
/// bytes it places clamped to the file's text, as `LineCounter::at_seam` clamps them (a file that
/// hands its whole text on keeps the place of the bytes as read in the whole-file route).
fn comparable(seam: &Seam, len: usize) -> Seam {
    Seam {
        base: seam.base.min(len),
        earlier: seam.earlier.as_ref().map(|parts| {
            parts
                .iter()
                .map(|part| super::super::SeamPart {
                    end: part.end.min(len),
                    ..part.clone()
                })
                .collect()
        }),
        raw_ends: None,
        // The BOM's lead counts only on the file's first line, which a window that starts past
        // dropped blank lines no longer holds: the lines of the documents say whether it counted.
        lead: 0,
        ..seam.clone()
    }
}

fn whole_route(files: &[Vec<u8>]) -> Run {
    let mut raws: Vec<Vec<u8>> = files.to_vec();
    let cuts = strip_leading_json_bom(raws.iter_mut());
    let mut seams = stitch_json_file_seams(raws.iter_mut(), false, false, &cuts);
    // The mark jq's first read held, as `get_inputs` records it (#7569).
    super::super::note_bom_leads(&mut seams, &cuts, raws.len());
    let raws: Vec<Vec<u8>> = raws
        .into_iter()
        .enumerate()
        .map(|(index, raw)| utf8_lossy_document(raw, seams.get_mut(index)).0)
        .collect();
    let mut run = Run {
        docs: Vec::new(),
        seams: seams
            .iter()
            .zip(&raws)
            .map(|(seam, raw)| comparable(seam, raw.len()))
            .collect(),
        fault: None,
    };
    for (index, raw) in raws.iter().enumerate() {
        let (mut values, split_error) = split_json_values(raw);
        if let (Some(offset), Some(&last)) = (split_error, values.last()) {
            if bare_token_lost_to_fault(raw, last, offset, false) {
                values.pop();
            }
        }
        let mut counter = LineCounter::at_seam(raw, seams[index].clone());
        for (start, end) in values {
            run.docs
                .push((index, raw[start..end].to_vec(), counter.read_end_line(end)));
        }
        if let Some(offset) = split_error {
            let line = parse_error_line_after(raw, offset, seams[index].clone(), false, 0);
            run.fault = Some((index, line));
            break;
        }
    }
    run
}

fn windowed_route(files: &[Vec<u8>], block: usize) -> (Run, usize) {
    let handles: Vec<(Rc<File>, u64)> = files
        .iter()
        .map(|bytes| {
            let mut file = tempfile::tempfile().expect("a temp file");
            file.write_all(bytes).expect("written");
            file.rewind().expect("rewound");
            (Rc::new(file), bytes.len() as u64)
        })
        .collect();
    windowed_run(files, WindowedFiles::new(handles, block))
}

/// The files written under `dir`, to be opened by path ([`NamedFile`]): what a list longer than
/// the handles the run holds is read as (#7024).
fn named_files(dir: &std::path::Path, files: &[Vec<u8>]) -> Vec<Rc<NamedFile>> {
    files
        .iter()
        .enumerate()
        .map(|(n, bytes)| {
            let path = dir.join(format!("f{n}.json"));
            std::fs::write(&path, bytes).expect("written");
            Rc::new(NamedFile::new(path))
        })
        .collect()
}

fn windowed_named_route(files: &[Vec<u8>], block: usize) -> (Run, usize) {
    let dir = tempfile::tempdir().expect("a temp dir");
    let named = named_files(dir.path(), files);
    windowed_run(files, WindowedFiles::named(&named, block))
}

fn windowed_run(files: &[Vec<u8>], mut reader: WindowedFiles) -> (Run, usize) {
    let mut run = Run {
        docs: Vec::new(),
        seams: vec![Seam::NONE; files.len()],
        fault: None,
    };
    let mut firsts = vec![true; files.len()];
    let mut ends = vec![(0usize, 0usize); files.len()];
    let mut peak = 0;
    while let Some((index, window)) = reader.next_window().expect("reads") {
        peak = peak.max(window.raw.len());
        let raw = window.raw;
        let mut values = window.values.clone();
        if let (Some(offset), Some(&last)) = (window.split_error, values.last()) {
            if bare_token_lost_to_fault(raw, last, offset, false) {
                values.pop();
            }
        }
        let mut counter = LineCounter::at_seam(raw, window.seam.clone());
        counter.set_lines_before(window.lines_before);
        for (start, end) in values {
            run.docs
                .push((index, raw[start..end].to_vec(), counter.read_end_line(end)));
        }
        // The seam: what the front took, from the file's first window, and what the end gave
        // up, from its last.
        if std::mem::take(&mut firsts[index]) {
            run.seams[index] = window.seam.clone();
        }
        ends[index] = (window.seam.base, raw.len());
        if window.seam.moved_len > 0 || window.seam.moved_newline.is_some() {
            run.seams[index].moved_len = window.seam.moved_len;
            run.seams[index].moved_newline = window.seam.moved_newline;
        }
        if let Some(offset) = window.split_error {
            let line = parse_error_line_after(
                raw,
                offset,
                window.seam.clone(),
                false,
                window.lines_before,
            );
            run.fault = Some((index, line));
            break;
        }
    }
    run.seams = run
        .seams
        .iter()
        .zip(&ends)
        .map(|(seam, &(base, len))| comparable(seam, if base > 0 { len } else { usize::MAX }))
        .collect();
    (run, peak)
}

fn assert_same(files: &[Vec<u8>], block: usize) {
    // A list that opens with a mark cut across files is not the windows' to read (#7566).
    if first_with_bytes_is_a_cut_bom(files) {
        return;
    }
    let want = whole_route(files);
    // Held handles, and the same files opened a file at a time by path (#7024).
    assert_same_as(files, block, &want, windowed_route(files, block).0);
    assert_same_as(files, block, &want, windowed_named_route(files, block).0);
}

fn assert_same_as(files: &[Vec<u8>], block: usize, want: &Run, got: Run) {
    let shown: Vec<String> = files
        .iter()
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    assert_eq!(
        got.docs, want.docs,
        "documents of {shown:?} at block {block}"
    );
    assert_eq!(got.fault, want.fault, "fault of {shown:?} at block {block}");
    // The seams of the files up to the fault (the run stops there, and the windows after it
    // are never made).
    let upto = want.fault.map_or(files.len(), |(index, _)| index + 1);
    assert_eq!(
        got.seams[..upto],
        want.seams[..upto],
        "seams of {shown:?} at block {block}"
    );
}

const BLOCKS: &[usize] = &[1, 2, 3, 5, 8, 13, 64, 4096];

fn cut(text: &[u8], at: &[usize]) -> Vec<Vec<u8>> {
    let mut files = Vec::new();
    let mut from = 0;
    for &to in at {
        files.push(text[from..to].to_vec());
        from = to;
    }
    files.push(text[from..].to_vec());
    files
}

#[test]
fn whole_files_and_open_tails_read_as_the_whole_file_route_reads_them() {
    let streams: &[&[&[u8]]] = &[
        &[b"1\n2\n", b"3\n4\n"],
        &[b"{\"a\":1}\n", b"{\"a\":2}\n"],
        &[b"{\"a\":", b"1}\n{\"b\":2}\n"],
        &[b"1\n12", b"34\n5\n"],
        &[b"tr", b"ue\nfalse\n"],
        &[b"\"ab", b"cd\"\n1\n"],
        &[b"[1,\n2,", b"\n3]\n[4]\n"],
        &[b"1", b"", b"2\n"],
        &[b"[1,", b"", b"2]\n"],
        &[b"[1,", b"2,", b"3,", b"4]\n7\n"],
        &[b"", b"", b"1\n"],
        &[b"1\n", b"", b""],
        &[b"1\n2", b""],
        &[b"[1,2", b""],
        &[b"1\n2", b"\n3\n"],
        &[b"\xef\xbb\xbf1\n", b"2\n"],
        &[b"", b"\xef\xbb\xbf1\n"],
        &[b"1\n", b"\xef\xbb\xbf2\n"],
        &[b"1\n}\n", b"2\n"],
        &[b"1\n[1,\n", b"}\n2\n"],
        &[b"{\"a\":1}\n12", b"x\n3\n"],
        &[b"{\"s\":\"\xe2\x82", b"\xac\"}\n1\n"],
        &[b"\"\xe2", b"\x82\xac\"\n"],
        &[b"\"a\xff", b"\xffb\"\n"],
        &[b"\"a\xff", b"b\"\n9\n"],
        &[b"[\"x\xe2\x82", b"\xac\",\n\"\xc3", b"\xa9\"]\n"],
        &[b"1\n2\n3\n", b"\n\n", b"4 5\n6", b" 7\n"],
        &[b"{\"a\":\n", b"1}\n{\"a\":\n", b"2}\n"],
        &[b"{\"a\":[\n", b"1,\n", b"2]}\n"],
        // A carry with line breaks in it, the document it opens finished a few lines in, and more after.
        &[b"{\"a\":\n\"b\":", b"1}\n2\n3\n}\n"],
        &[b"[1,\n2,\n3,", b"4]\n5\n[6,\n", b"7]\n8\n"],
        &[b"1\n[\n\n\n", b"2]\n\n3\n"],
    ];
    for files in streams {
        let files: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        for &block in BLOCKS {
            assert_same(&files, block);
        }
    }
}

/// jq reads a line 4095 bytes at a time, and the line a document ends on is the count through the end
/// of the read that completes it: a carry of more than that with a line break in it, and a document
/// that finishes it a few bytes into the next file, put the later reads at offsets that only the carry's
/// seam knows (#4316, #7024). Dropping the carry's first line, and the seam with it, moved them.
#[test]
fn a_long_carry_keeps_the_reads_of_the_first_line_aligned_7024() {
    let mut first = b"1\n[\n".to_vec();
    first.extend(std::iter::repeat_n(*b"1,", 2045).flatten());
    let mut second = b"1] 7 [\n".to_vec();
    second.extend(std::iter::repeat_n(*b"1\n", 40).flatten());
    second.extend_from_slice(b"]\n8\n");
    let files = [first, second];
    for &block in BLOCKS {
        assert_same(&files, block);
    }
    // The same with the line of the open document longer than two reads.
    let mut first = b"[\n".to_vec();
    first.extend(std::iter::repeat_n(*b"1,", 5000).flatten());
    let mut second = b"1] 7 [\n".to_vec();
    second.extend(std::iter::repeat_n(*b"1\n", 40).flatten());
    second.extend_from_slice(b"]\n8\n");
    for &block in BLOCKS {
        assert_same(&[first.clone(), second.clone()], block);
    }
}

/// Every way to cut a stream into two or three files, and several block sizes.
#[test]
fn a_stream_cut_anywhere_reads_as_the_whole_file_route_reads_it() {
    let texts: &[&[u8]] = &[
        b"{\"a\":1}\n[1,\n2]\n\"x y\"\n12 true\nnull\n",
        b"{\"k\":\"caf\xc3\xa9 \xe2\x82\xac\"}\n1\n",
        b"\"a\xffb\" [1,\n\xfe]\n7\n",
        b"\xef\xbb\xbf{\"a\":1}\n2",
        b"1\n2 }\n3\n",
        b"{\"a\":1}\n[1 2]\n3\n",
        b"nul\n1\n",
        b"[[[1,\n2],\n3],\n4]\n5\n",
    ];
    for text in texts {
        for first in 0..=text.len() {
            assert_same(&cut(text, &[first]), 3);
            assert_same(&cut(text, &[first]), 4096);
            for second in (first..=text.len()).step_by(3) {
                assert_same(&cut(text, &[first, second]), 2);
            }
        }
    }
}

#[test]
fn random_streams_cut_into_files_read_as_the_whole_file_route_reads_them() {
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let pieces: &[&[u8]] = &[
        b"{\"a\":1}",
        b"[1,2,\n3]",
        b"12",
        b"true",
        b"\"str\"",
        b"\"caf\xc3\xa9\"",
        b"\"\xe2\x82\xac\"",
        b"{\"x\":{\"y\":[null,\n1.5e3]}}",
        b"\n",
        b"\n\n",
        b" ",
        b"\t",
        b"null",
        b"\"a\xffb\"",
        b"\"\xe2\x82\"",
        b"[",
        b"]",
        b"}",
        b"{\"k\":",
        b"x1",
        b"-0.5",
        b"\"esc \\\" \\\\ \\u00e9\"",
    ];
    for round in 0..3000 {
        let mut text = Vec::new();
        if round % 17 == 0 {
            text.extend_from_slice(b"\xef\xbb\xbf");
        }
        for _ in 0..(next() % 12) {
            text.extend_from_slice(pieces[(next() % pieces.len() as u64) as usize]);
            if next() % 3 != 0 {
                text.push(if next() % 2 == 0 { b'\n' } else { b' ' });
            }
        }
        let mut cuts: Vec<usize> = (0..(next() % 4))
            .map(|_| (next() % (text.len() as u64 + 1)) as usize)
            .collect();
        cuts.sort_unstable();
        let files = cut(&text, &cuts);
        for &block in &[1usize, 3, 7, 16, 100, 1 << 20] {
            assert_same(&files, block);
        }
    }
}

/// What a window holds is a window and the document being run, not the files: many documents over
/// several files, a token open at each cut, never hold more than a few windows' text.
#[test]
fn the_text_held_is_a_window_not_the_files_7024() {
    let record = |i: usize| format!("{{\"id\":{i},\"name\":\"user {i}\"}}\n");
    let text: Vec<u8> = (0..30_000).flat_map(|i| record(i).into_bytes()).collect();
    let at = [text.len() / 3 + 7, 2 * text.len() / 3 + 3];
    let files = cut(&text, &at);
    let (run, peak) = windowed_route(&files, 4096);
    assert_eq!(run.docs.len(), 30_000);
    assert!(peak < 4 * 4096, "held {peak} bytes of {}", text.len());
}

/// An invalid byte substituted in one file makes every later window say so: a message that names a
/// position is worded from the files read again, as the whole-file route does for any substituted
/// file.
#[test]
fn a_substitution_in_an_earlier_file_is_remembered_7024() {
    let files = [b"{\"a\":\"\xff\"}\n1".to_vec(), b"\n2\n".to_vec()];
    let handles: Vec<(Rc<File>, u64)> = files
        .iter()
        .map(|bytes| {
            let mut file = tempfile::tempfile().expect("a temp file");
            file.write_all(bytes).expect("written");
            file.rewind().expect("rewound");
            (Rc::new(file), bytes.len() as u64)
        })
        .collect();
    let mut reader = WindowedFiles::new(handles, 4096);
    let mut seen = Vec::new();
    while let Some((index, window)) = reader.next_window().expect("reads") {
        seen.push((index, window.substituted));
    }
    assert_eq!(seen, vec![(0, true), (1, true)]);
}

fn temp_file(bytes: &[u8]) -> File {
    let mut file = tempfile::tempfile().expect("a temp file");
    file.write_all(bytes).expect("written");
    file.rewind().expect("rewound");
    file
}

/// A length of 0 is not known to be (`stat` says it of a `/proc` file that has content): the file is
/// read to its end, and a file that holds less than it was said to is over at its end.
#[test]
fn a_length_that_is_not_known_or_not_true_is_read_to_the_end_7024() {
    let mut reader = WindowedFiles::new(
        vec![
            (Rc::new(temp_file(b"1\n2\n")), 0),
            (Rc::new(temp_file(b"3\n")), 0),
            (Rc::new(temp_file(b"4\n5\n")), 100),
        ],
        4096,
    );
    let mut seen = Vec::new();
    while let Some((index, window)) = reader.next_window().expect("reads") {
        for &(start, end) in &window.values {
            seen.push((index, window.raw[start..end].to_vec()));
        }
    }
    let want: Vec<(usize, Vec<u8>)> = [(0, "1"), (0, "2"), (1, "3"), (2, "4"), (2, "5")]
        .iter()
        .map(|&(index, text)| (index, text.as_bytes().to_vec()))
        .collect();
    assert_eq!(seen, want);
    // A file whose `stat` length is 0 and which has bytes is not an empty one: a BOM at the front of
    // the next is a byte of the stream, not the front of it.
    let mut reader = WindowedFiles::new(
        vec![
            (Rc::new(temp_file(b"1\n")), 0),
            (Rc::new(temp_file(b"\xef\xbb\xbf2\n")), 5),
        ],
        4096,
    );
    let mut faulted = None;
    while let Some((index, window)) = reader.next_window().expect("reads") {
        if window.split_error.is_some() {
            faulted = Some(index);
        }
    }
    assert_eq!(faulted, Some(1));
    // The second read of the stream, for a fault's wording, goes on to the next file when one gives out
    // early, and reads the one of unknown length to its end.
    let (a, b, c) = (
        Rc::new(temp_file(b"1\n")),
        Rc::new(temp_file(b"2\n")),
        Rc::new(temp_file(b"}\n")),
    );
    let reread = Reread::new_many(&[(a, 100), (b, 0), (c, 2)]);
    assert_eq!(
        reread.stream_fault().as_deref(),
        Some("Unmatched '}' at line 3, column 1")
    );
}

/// #7024: the rest a `LineWindows` hands over is what its windows would have read: up to the length
/// the source had when it was opened, not what was appended since.
#[test]
fn the_rest_stops_at_the_length_known_at_the_start_7024() {
    let source = b"a\nb\nc\nappended later\n".to_vec();
    let mut windows = LineWindows::new(
        Box::new(std::io::Cursor::new(source)),
        Some(6),
        2,
        Vec::new(),
    );
    assert_eq!(windows.next_window(None, |_| {}), Some(b"a\n".to_vec()));
    assert_eq!(windows.take_rest(|_| {}), b"b\nc\n".to_vec());
    assert!(windows.finished());
}

/// A file with no line break to cut a window at (one long document) is read on for all of what is left
/// in one go, once the reads that asked for twice as much are 4 MiB: for a file whose length is known the
/// rest of it, and for one whose length is not a few windows at a time.
#[test]
fn one_long_line_is_read_on_whether_or_not_the_length_is_known_7024() {
    let mut text = b"[1".to_vec();
    text.extend(std::iter::repeat_n(*b",1", 4_500_000).flatten());
    text.extend_from_slice(b"]\n");
    for len in [text.len() as u64, 0] {
        let mut reader = WindowedFiles::new(vec![(Rc::new(temp_file(&text)), len)], 1 << 16);
        let mut documents = Vec::new();
        while let Some((_, window)) = reader.next_window().expect("reads") {
            documents.extend(window.values.iter().map(|&(start, end)| end - start));
        }
        assert_eq!(documents, vec![text.len() - 1], "length {len}");
    }
}

/// A read that failed is returned after its file's last window, so the documents before it are run, and
/// the files after it are not reached by the caller that stops there.
#[test]
fn a_failed_read_is_returned_after_the_files_last_window_7024() {
    let mut reader = WindowedFiles::new(
        vec![
            (Rc::new(temp_file(b"1\n")), 2),
            (Rc::new(temp_file(b"2\n")), 2),
        ],
        4096,
    );
    assert!(reader.reach_a_file_with_windows_left().expect("opens"));
    reader.current.as_mut().expect("a file").read_error = Some(io::Error::other("injected"));
    let (index, window) = reader.next_window().expect("reads").expect("a window");
    assert_eq!((index, window.values.len()), (0, 1));
    let Err(error) = reader.next_window() else {
        panic!("the failure follows the last window");
    };
    assert_eq!(error.to_string(), "injected");
    let (index, window) = reader.next_window().expect("reads").expect("a window");
    assert_eq!((index, window.values.len()), (1, 1));
    assert!(reader.next_window().expect("done").is_none());
}

/// Files judged by path are read a file at a time, whatever their number, as the whole-file route
/// reads them (#7024): two hundred files, a token open where many of them end.
#[test]
fn many_named_files_read_as_the_whole_file_route_reads_them_7024() {
    let text: Vec<u8> = (0..2_000)
        .flat_map(|i| format!("{{\"id\":{i},\"s\":\"x{i}\"}}\n").into_bytes())
        .collect();
    let at: Vec<usize> = (1..200).map(|n| n * text.len() / 200 + n % 7).collect();
    let files = cut(&text, &at);
    let want = whole_route(&files);
    assert_eq!(want.docs.len(), 2_000);
    for block in [64, 4096] {
        assert_same_as(&files, block, &want, windowed_named_route(&files, block).0);
    }
}

/// A file of a long list that `-R` reads is opened when it is first read (#7024): one that will not
/// open reads as no bytes, however often it is read, and its failure is noted once.
#[cfg(unix)]
#[test]
fn a_file_read_when_reached_that_will_not_open_reads_as_none_and_is_noted_once_7024() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let present = dir.path().join("present.txt");
    std::fs::write(&present, b"one\ntwo\n").expect("written");
    let mut seen = String::new();
    let mut reader = OpenWhenRead::new(present.clone(), 3, false);
    reader.read_to_string(&mut seen).expect("reads");
    assert_eq!(seen, "one\ntwo\n");
    // Read to its end, it holds no descriptor (#7197), and reads nothing more though the file grows.
    assert!(reader.file.is_none(), "closed at its end");
    std::fs::write(&present, b"one\ntwo\nthree\n").expect("written");
    let mut buf = [0u8; 16];
    assert_eq!(reader.read(&mut buf).expect("reads as empty"), 0);
    assert!(reader.file.is_none(), "not opened again");
    let missing = dir.path().join("missing.txt");
    super::super::PENDING_OPEN_FAILURES.with(|pending| pending.borrow_mut().clear());
    let mut reader = OpenWhenRead::new(missing, 7, true);
    assert_eq!(reader.read(&mut buf).expect("reads as empty"), 0);
    assert_eq!(reader.read(&mut buf).expect("still empty"), 0);
    let noted = super::super::PENDING_OPEN_FAILURES.with(|pending| pending.borrow().len());
    assert_eq!(noted, 1, "the failure is noted once");
    // A directory opens on Unix and fails at its first read: it is noted too.
    let mut reader = OpenWhenRead::new(dir.path().to_path_buf(), 8, true);
    assert_eq!(reader.read(&mut buf).expect("reads as empty"), 0);
    let noted = super::super::PENDING_OPEN_FAILURES.with(|pending| pending.borrow().len());
    assert_eq!(noted, 2);
    super::super::PENDING_OPEN_FAILURES.with(|pending| pending.borrow_mut().clear());
}

/// The second read of files opened by path words the stream's first fault as jq's parser does over
/// the files joined, opening each in turn, and names the file the fault lies in, which is as far as
/// jq's reader goes; it reads each file as the run read it, so a file the run read as no bytes is
/// left out, and it declines once a file the run read is no longer at its path.
#[cfg(unix)]
#[test]
fn named_files_are_read_again_as_the_run_read_them_7024() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let files = [
        b"{\"a\":1}\n{\"a\":".to_vec(),
        b"2}\n{\"b\":[1 2]}\n".to_vec(),
        b"{\"c\":3}\n".to_vec(),
    ];
    let named = named_files(dir.path(), &files);
    let mut reader = WindowedFiles::named(&named, 4096);
    while reader.next_window().expect("reads").is_some() {}
    let reread = Reread::new_named(&named);
    let joined: Vec<u8> = files.concat();
    let want = succinctly::jq::jq_stream_fault(std::iter::once(joined), 1, 0);
    assert!(want.is_some(), "the stream has a fault");
    assert_eq!(reread.stream_fault(), want);
    assert_eq!(
        reread.fault_source(),
        Some(1),
        "the fault is in the second file"
    );
    // Replaced after the run read it: the second read declines.
    let other = dir.path().join("other.json");
    std::fs::write(&other, &files[1]).expect("written");
    std::fs::rename(&other, dir.path().join("f1.json")).expect("replaced");
    assert_eq!(Reread::new_named(&named).stream_fault(), None);
    // A file the run could not open is no bytes to the second read, and a fault at the end of
    // the stream is past every file.
    let named = named_files(
        dir.path(),
        &[b"1\n[".to_vec(), b"2\n".to_vec(), b"3".to_vec()],
    );
    std::fs::remove_file(dir.path().join("f1.json")).expect("removed");
    let mut reader = WindowedFiles::named(&named, 4096);
    while reader.next_window().expect("reads").is_some() {}
    let reread = Reread::new_named(&named);
    let want = succinctly::jq::jq_stream_fault(std::iter::once(&b"1\n[3"[..]), 1, 0);
    assert_eq!(reread.stream_fault(), want);
    assert_eq!(reread.fault_source(), Some(3));
}

/// A file opened by path that will not open when the run reaches it is left out of the stream, as
/// the whole-file route leaves out a file it cannot open, so the open tail before it continues in
/// the file after it; its failure is handed to the run with its position. A last one is read as no
/// bytes, which ends the tail there. A file replaced at its path is read as it is now, as jq reads
/// what the path names when it gets there.
#[cfg(unix)]
#[test]
fn a_named_file_is_read_as_its_path_stands_when_the_run_reaches_it_7024() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let files = [
        b"1\n12".to_vec(),
        b"9\n".to_vec(),
        b"34\n".to_vec(),
        b"5".to_vec(),
    ];
    let named = named_files(dir.path(), &files);
    std::fs::remove_file(dir.path().join("f1.json")).expect("removed");
    std::fs::remove_file(dir.path().join("f3.json")).expect("removed");
    let mut reader = WindowedFiles::named(&named, 4096);
    let mut docs = Vec::new();
    let mut failed = Vec::new();
    let mut note = |at: usize, failure: super::super::InputFileOpenError| {
        failed.push((at, failure.to_string()));
    };
    while let Some((index, window)) = reader.next_window_noting(&mut note).expect("reads") {
        for &(start, end) in &window.values {
            docs.push((index, window.raw[start..end].to_vec()));
        }
    }
    assert_eq!(docs, vec![(0, b"1".to_vec()), (2, b"1234".to_vec())]);
    let names: Vec<String> = ["f1.json", "f3.json"]
        .iter()
        .map(|name| dir.path().join(name).display().to_string())
        .collect();
    assert_eq!(
        failed,
        vec![
            (
                1,
                format!(
                    "error: Could not open file {}: No such file or directory",
                    names[0]
                )
            ),
            (
                3,
                format!(
                    "error: Could not open file {}: No such file or directory",
                    names[1]
                )
            ),
        ]
    );
    // A tail held at a last file that does not open ends there, in that file's place.
    let named = named_files(dir.path(), &[b"1\n77".to_vec(), b"8\n".to_vec()]);
    std::fs::remove_file(dir.path().join("f1.json")).expect("removed");
    let mut reader = WindowedFiles::named(&named, 4096);
    let mut docs = Vec::new();
    while let Some((index, window)) = reader.next_window_noting(&mut |_, _| {}).expect("reads") {
        for &(start, end) in &window.values {
            docs.push((index, window.raw[start..end].to_vec()));
        }
    }
    assert_eq!(docs, vec![(0, b"1".to_vec()), (1, b"77".to_vec())]);
    // Replaced: the new file is read, and the second read reads it too.
    let named = named_files(dir.path(), &[b"1\n".to_vec(), b"2\n".to_vec()]);
    let other = dir.path().join("other.json");
    std::fs::write(&other, b"20\n21\n").expect("written");
    std::fs::rename(&other, dir.path().join("f1.json")).expect("replaced");
    let mut reader = WindowedFiles::named(&named, 4096);
    let mut count = 0;
    while let Some((_, window)) = reader.next_window().expect("reads") {
        count += window.values.len();
    }
    assert_eq!(count, 3);
    assert_eq!(Reread::new_named(&named).stream_fault(), None);
}

/// #7987 step 8: under the reader model every file of a `--seq` list that is not plain records,
/// and that jq's parser reaches past an RS with the mark decided (or that opens with one), is read
/// by a gate of its own, whatever its first byte, from the state the files before left the parser
/// in, and the stream goes on past it: the run shows every value (with its file) and every warning
/// as jq's reader reads the files, unless the stream is handed on as before (at a file the parser
/// reaches still waiting for its first RS, or where a value or a read runs on across a seam out
/// of such a file), and then up to there.
#[cfg(unix)]
#[test]
fn a_seq_list_reads_every_file_through_the_model_7987() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let kinds: [&[u8]; 12] = [
        b"\x1e1\n\x1e\"ab\"\n",
        b"\x1e[]\n\x1e{\n}\n",
        b"\x1enan\n\x1e} 6\n\x1e7\n",
        b"garbage\n\x1e2\n",
        b"",
        b"\x1e\"cd\"",
        b"\x1e3\n\x1e4",
        b"\xef\xbb\xbf\x1e5\n",
        b"\x1e\x00\n\x1e\"\xff\"\n",
        b"\n\n",
        b"\x1e[1,\n",
        b"\x1e\"a\x1e\"\n\x1e8\n",
    ];
    let (mut compared, mut handed_on) = (0, 0);
    for seed in 0..400usize {
        let count = 2 + seed % 3;
        let files: Vec<Vec<u8>> = (0..count)
            .map(|i| kinds[(seed * 7 + i * (seed / 3 + 1)) % kinds.len()].to_vec())
            .collect();
        let named = named_files(dir.path(), &files);
        let slot = SeqFilesTailSlot::default();
        let mut reader = WindowedFiles::named(&named, 4096)
            .blanking_rs()
            .certifying_seq_files(Rc::clone(&slot));
        let mut shown = Vec::new();
        while let Some((index, window)) = reader.next_window_noting(&mut |_, _| {}).expect("reads")
        {
            let mut met = window.notes.iter().peekable();
            for &(start, end) in &window.values {
                while let Some((_, line)) = met.next_if(|&&(at, _)| at < start) {
                    shown.push(line.clone());
                }
                let text = String::from_utf8_lossy(&window.raw[start..end]);
                shown.push(format!("{text} in {index}"));
            }
            shown.extend(met.map(|(_, line)| line.clone()));
        }
        let sources: Vec<(Option<usize>, Vec<u8>)> = files
            .iter()
            .enumerate()
            .map(|(i, bytes)| (Some(i), bytes.clone()))
            .collect();
        let stream = files.concat();
        let mut events: Vec<(usize, String)> = Vec::new();
        let walk = crate::cli::jq_seq_reader::walk_stream_collecting_at(
            &sources,
            false,
            false,
            crate::cli::jq_seq_reader::Tail::Opened,
            &mut |warning, at| events.push((at, warning.to_string())),
        );
        let mut events = events.into_iter().peekable();
        let mut want = Vec::new();
        for (&(start, end), &(source, _)) in walk.values.iter().zip(&walk.locations) {
            while let Some((_, warning)) = events.next_if(|&(at, _)| at < start) {
                want.push(warning);
            }
            let text = String::from_utf8_lossy(&stream[start..end]);
            want.push(format!("{text} in {source}"));
        }
        want.extend(events.map(|(_, warning)| warning));
        let case = format!("{files:?}");
        if slot.borrow_mut().take().is_some() {
            // Handed on from a seam a value or a read runs on across: what came before it.
            handed_on += 1;
            assert_eq!(shown, want[..shown.len()], "{case}");
        } else {
            compared += 1;
            assert_eq!(shown, want, "{case}");
        }
    }
    assert!(compared > 150 && handed_on > 0, "{compared} {handed_on}");
}

/// #8214: `read_seq_by_model` returns `SeqModelStep::Decline` -> `hand_on_seq_tail` when a
/// non-last file of a multi-file `--seq` list reaches EOF with a value still open across the
/// file seam (container, string, or bare literal), populating `SeqFilesTail::front` with the
/// un-handed-out remainder behind the resumed front. A lone `--seq` stream (`files == 1`)
/// never reaches that decline, including when it ends inside an open value or holds no RS.
#[cfg(unix)]
#[test]
fn seq_model_declines_on_open_value_across_file_seam_8214() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let plain = b"\x1e1\n\x1e2\n";
    struct Case {
        name: &'static str,
        suffix: &'static [u8],
        second: &'static [u8],
        want_front: &'static [u8],
    }
    let cases = [
        Case {
            name: "open object no newline",
            suffix: b"\x1e}x\n\x1e{\"open\":",
            second: b"1}\n",
            want_front: b"\x1e\n\n\x1e}x\n\x1e{\"open\":",
        },
        Case {
            name: "open object with newline",
            suffix: b"\x1e}x\n\x1e{\"open\":\n",
            second: b"1}\n",
            want_front: b"\x1e\n\n\x1e}x\n\x1e{\"open\":\n",
        },
        Case {
            name: "open string",
            suffix: b"\x1e\"hello",
            second: b" world\"\n",
            want_front: b"\x1e\n\n\x1e\"hello",
        },
        Case {
            name: "open number",
            suffix: b"\x1e42",
            second: b"3\n",
            want_front: b"\x1e\n\n\x1e42",
        },
    ];
    for Case {
        name,
        suffix,
        second,
        want_front,
    } in cases
    {
        let first = [plain.as_slice(), suffix].concat();
        let named = named_files(dir.path(), &[first, second.to_vec()]);
        let slot = SeqFilesTailSlot::default();
        let mut reader = WindowedFiles::named(&named, 4096)
            .blanking_rs()
            .certifying_seq_files(Rc::clone(&slot));
        let mut values = 0usize;
        while let Some((index, window)) = reader.next_window_noting(&mut |_, _| {}).expect("reads")
        {
            assert_eq!(index, 0, "{name}");
            values += window.values.len();
        }
        assert_eq!(values, 2, "{name}: plain prefix ran before decline");
        let tail = slot
            .borrow_mut()
            .take()
            .expect("open value across file seam declines and hands on");
        assert_eq!(tail.index, 0, "{name}");
        assert_eq!(tail.lines, 0, "{name}");
        let front = tail.front.expect("declined mid-file carries SeqFront");
        assert!(front.error.is_none(), "{name}");
        assert_eq!(front.stream, want_front, "{name}");
    }
    // Single-source `--seq` streams (`files == 1`) never reach the seam decline.
    for (name, stream) in [
        (
            "lone open object",
            [plain.as_slice(), b"\x1e}x\n\x1e{\"open\":"].concat(),
        ),
        ("lone no rs", b"abandoned text\nwithout rs".to_vec()),
    ] {
        let mut file = tempfile::tempfile().expect("a temp file");
        file.write_all(&stream).expect("written");
        file.rewind().expect("rewound");
        let slot = SeqTailSlot::default();
        let mut reader =
            WindowedFile::from_seq_pipe(Rc::new(file), Vec::new(), 4096, Rc::clone(&slot));
        while reader.next_window().expect("reads").is_some() {}
        assert!(
            slot.borrow().is_none(),
            "{name}: lone stream never declines"
        );
    }
}

/// #7221: the byte a file's plain records leave at index 1 of jq's token buffer is
/// [`crate::cli::jq_seq_reader::token_byte_after`]'s over the whole file, read from the end a stretch
/// at a time: past a last record bigger than a stretch, and past records that write nothing there.
#[cfg(unix)]
#[test]
fn seq_token_byte_is_read_from_the_end_of_the_file_7221() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let mut big = b"\x1e\"xy\"\n\x1e[".to_vec();
    while big.len() < 3 * TAIL_PROBE as usize {
        big.extend_from_slice(b"[],");
    }
    big.extend_from_slice(b"[]]\n");
    let mut many_empty = b"\x1e\"pq\"\n".to_vec();
    while many_empty.len() < 2 * TAIL_PROBE as usize {
        many_empty.extend_from_slice(b"\x1e{}\n");
    }
    for (name, bytes) in [
        ("one record", b"\x1e\"ab\"\n".to_vec()),
        ("a number last", b"\x1e\"ab\"\n\x1e7\n".to_vec()),
        ("nothing writes it", b"\x1e[]\n\x1e\"\"\n".to_vec()),
        ("a big last record", big),
        ("many records that write nothing", many_empty),
    ] {
        let path = dir.path().join("f.seq");
        std::fs::write(&path, &bytes).expect("written");
        let file = File::open(&path).expect("opens");
        assert_eq!(
            seq_token_byte_in(&file, bytes.len() as u64).expect("reads"),
            crate::cli::jq_seq_reader::token_byte_after(&bytes),
            "{name}"
        );
    }
}
