use super::*;
use crate::cli::jq_seq_reader::number_is_valid;

fn read_one(input: &[u8]) -> StreamErrorsRead {
    read(&[(None, input.to_vec())])
}

/// The events the reader yielded before the first parse error, each with the lines it had read.
fn before_fault(input: &str) -> Vec<(String, usize)> {
    let read = read_one(input.as_bytes());
    let Some(end) = read.first_error else {
        return Vec::new();
    };
    read.values
        .iter()
        .zip(read.locations.iter().map(|&(_, lines)| lines))
        .take(end)
        .map(|(event, lines)| (event.to_json(), lines))
        .collect()
}

/// The events and the warnings `--seq --stream` (`--stream-errors` when `events`) reads.
fn seq_events(input: &str, slurp: bool, events: bool) -> (Vec<String>, Vec<String>) {
    let read = read_seq(&[(None, input.as_bytes().to_vec())], slurp, events, false);
    (
        read.values.iter().map(OwnedValue::to_json).collect(),
        read.faults.into_iter().map(|fault| fault.message).collect(),
    )
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

/// #6115: a record gives the events its bytes complete, so one cut short gives those before the
/// cut, and the fault is a warning of its own (rows captured from jq 1.7.1).
#[test]
fn a_seq_record_gives_the_events_before_its_fault_6115() {
    assert_eq!(
        seq_events("\u{1e}[1]\n\u{1e}{\"a\":2}\n", false, false),
        (
            strings(&["[[0],1]", "[[0]]", "[[\"a\"],2]", "[[\"a\"]]"]),
            vec![]
        )
    );
    assert_eq!(
        seq_events("\u{1e}[1,\n\u{1e}{\"a\":2}\n", false, false),
        (
            strings(&["[[0],1]", "[[\"a\"],2]", "[[\"a\"]]"]),
            strings(&["Truncated value at line 2, column 1"])
        )
    );
    assert_eq!(
        seq_events("\u{1e}[1,2", false, false),
        (
            strings(&["[[0],1]"]),
            strings(&["Unfinished JSON term at EOF at line 1, column 5"])
        )
    );
}

/// #6115: under `--stream-errors` the fault is an event, with the path where the parser stood,
/// and text with no RS byte is abandoned at EOF.
#[test]
fn a_seq_fault_is_an_event_under_stream_errors_6115() {
    assert_eq!(
        seq_events("\u{1e}[1,2\u{1e}[3]\n", false, true),
        (
            strings(&[
                "[[0],1]",
                "[\"Truncated value at line 1, column 6\",[1]]",
                "[[0],3]",
                "[[0]]"
            ]),
            vec![]
        )
    );
    assert_eq!(
        seq_events("null", false, true),
        (
            strings(&["[\"Unfinished abandoned text at EOF at line 1, column 4\",[]]"]),
            vec![]
        )
    );
}

/// #6115: `-s` closes its array at the call that empties jq's buffer, and a fault earlier in
/// that buffer moves the call past the events the last byte left pending.
#[test]
fn a_seq_slurp_closes_its_array_after_the_faults_6115() {
    assert_eq!(
        seq_events("\u{1e}[1]\n\u{1e}[2", true, false),
        (
            strings(&["[[[0],1],[[0]]]"]),
            strings(&["Unfinished JSON term at EOF at line 2, column 3"])
        )
    );
    let (values, faults) = seq_events("\u{1e}\"u\u{1e}]tu}-:][1]", true, false);
    assert_eq!(values, strings(&["[[[0],1],[[0]]]"]));
    assert_eq!(faults.len(), 5);
}

/// #6115: the fault that comes after the slurped array, and the one that costs the array its
/// position.
#[test]
fn a_seq_slurp_reports_where_each_fault_fell_6115() {
    let read = read_seq(&[(None, b"\x1e[1]\n\x1e[2".to_vec())], true, false, false);
    assert_eq!(read.faults.len(), 1);
    assert_eq!(read.locations, vec![(0, CLOSED)]);
    assert!(!read.faults[0].after_array);
    let read = read_seq(
        &[(None, b"\x1e[1]\n\x1e[2]\n".to_vec())],
        true,
        false,
        false,
    );
    assert!(read.faults.is_empty());
    assert_ne!(read.locations[0].1, CLOSED);
}

/// A `Read` that hands over `limit` bytes at most per call, as a pipe does.
struct Trickle {
    data: Vec<u8>,
    pos: usize,
    limit: usize,
}

impl std::io::Read for Trickle {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = out.len().min(self.limit).min(self.data.len() - self.pos);
        out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

type Observed = (
    Vec<(String, (usize, usize), Option<String>)>,
    (usize, (usize, usize), Option<usize>),
);

fn observe<S: StreamSource>(mut reader: Reader<S>) -> Observed {
    let mut yielded = Vec::new();
    while let Some(item) = reader.next_yielded() {
        yielded.push((item.value.to_json(), item.location, item.error));
    }
    let end = reader.end();
    (yielded, (end.inside, end.slurp_at, end.open_at_end))
}

/// #5498: the chunked reader makes the refills the in-memory one makes, however the underlying
/// reads are cut, so every input, location and the end of the stream agree.
#[test]
fn a_chunked_reader_yields_what_the_in_memory_reader_does_5498() {
    let long_line = format!("[{}1]\n[2]\n", "1,".repeat(3000));
    let exact: String = format!("[{}]\n{{\"a\":1}}\n", "1".repeat(4095 - 3)); // 4095-byte first line
    let one_over: String = format!("[{}]\n7", "1".repeat(4096 - 3));
    // #6760: a source whose last read fills the buffer with no newline, one that ends in a
    // NUL at the buffer's edge, and each followed by another source or by none.
    let full: String = format!("[{}]", "1".repeat(4095 - 2));
    let full_nul: String = format!("[{}\u{0}", "1".repeat(4095 - 2));
    let streams: Vec<Vec<&str>> = vec![
        vec![&full],
        vec![&full, "[2]"],
        vec![&full, "", "[2]"],
        vec!["[1]\n", &full, "}\n", "[3"],
        vec![&full_nul, "[2]"],
        vec![&full, &full, "7"],
        vec![""],
        vec!["1"],
        vec!["[1,2]"],
        vec!["[1,2]\n"],
        vec!["{\"a\":[1,{\"b\":null}],\"c\":\"x\"}\n\"s\"\n3\n"],
        vec!["[1,\n}\n]\n}\n7"],
        vec!["\u{feff}[1]\n"],
        vec!["[1,", "2]\n"],
        vec!["", "[1]", "", "\n[2]", ""],
        vec!["1", "2", "3 }", "4\n"],
        vec!["tru", "e\n[", "]\n"],
        vec!["[1]\n", "}\n", "[2"],
        vec!["a\u{0}b [1]\n", "[2]\u{0}[3]"],
        vec![&long_line],
        vec![&exact],
        vec![&one_over],
        vec![&long_line, &exact, "7"],
        vec!["\"x\ny\"\n[1]\n", "{\"a\"}\n"],
        vec!["\"\u{e9}\u{20ac}\"\n[\"\u{1f600}\"]\n"],
    ];
    let mut compared = 0;
    for files in &streams {
        let sources: Vec<(Option<usize>, Vec<u8>)> = files
            .iter()
            .enumerate()
            .map(|(i, text)| (Some(i), text.as_bytes().to_vec()))
            .collect();
        let want = observe(Reader::new(&sources));
        for limit in [1, 2, 3, 7, 64, 100_000] {
            for capacity in [1, 3, 16, 8192] {
                let openers: Vec<Opener> = files
                    .iter()
                    .map(|text| -> Opener {
                        let data = text.as_bytes().to_vec();
                        Box::new(move || -> std::io::Result<Box<dyn std::io::BufRead>> {
                            Ok(Box::new(std::io::BufReader::with_capacity(
                                capacity,
                                Trickle {
                                    data,
                                    pos: 0,
                                    limit,
                                },
                            )))
                        })
                    })
                    .collect();
                let got = observe(Reader::from_source(ChunkedSources::new(openers)));
                assert_eq!(
                    got, want,
                    "{files:?} read {limit} at a time through {capacity}"
                );
                if files
                    .iter()
                    .any(|text| text.contains('[') || text.contains('{'))
                {
                    assert!(!got.0.is_empty(), "{files:?} yields inputs");
                }
                compared += 1;
            }
        }
    }
    assert_eq!(compared, streams.len() * 6 * 4);
}

/// A `Read` that counts its calls, to see when the chunked reader reads.
struct Counting {
    data: Vec<u8>,
    pos: usize,
    reads: std::rc::Rc<std::cell::Cell<usize>>,
}

impl std::io::Read for Counting {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        self.reads.set(self.reads.get() + 1);
        let n = out.len().min(self.data.len() - self.pos);
        out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// #5498: a line is handed over without a read to find out whether another follows, so a pipe
/// from a producer that writes a line and waits gets that line's events at once.
#[test]
fn a_line_is_handed_over_before_the_source_is_read_again_5498() {
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = std::rc::Rc::clone(&reads);
    let opener: Opener = Box::new(move || {
        Ok(Box::new(std::io::BufReader::with_capacity(
            8192,
            Counting {
                data: b"[1]\n[2]\n".to_vec(),
                pos: 0,
                reads: counter,
            },
        )))
    });
    let mut sources = ChunkedSources::new(vec![opener]);
    let read_len = JQ_READER.read_len;
    let first = sources.held(0, 0, read_len);
    assert!(first.bytes.starts_with(b"[1]\n") && !first.to_end);
    assert_eq!(
        reads.get(),
        1,
        "the buffer was filled once, and no read looked past the line"
    );
    let second = sources.held(0, 4, read_len);
    assert!(second.bytes.starts_with(b"[2]\n") && !second.to_end);
    assert_eq!(reads.get(), 1, "the second line was in the buffer");
    // The end of the source is found by the read that finds it.
    let end = sources.held(0, 8, read_len);
    assert_eq!((end.bytes.is_empty(), end.to_end), (true, true));
    assert_eq!(reads.get(), 2);
    // And the reader over it hands out every event.
    let counter = std::rc::Rc::new(std::cell::Cell::new(0));
    let opener: Opener = Box::new(move || {
        Ok(Box::new(std::io::BufReader::new(Counting {
            data: b"[1]\n[2]\n".to_vec(),
            pos: 0,
            reads: counter,
        })))
    });
    let mut reader = Reader::from_source(ChunkedSources::new(vec![opener]));
    let mut events = Vec::new();
    while let Some((value, _)) = reader.next() {
        events.push(value.to_json());
    }
    assert_eq!(events, ["[[0],1]", "[[0]]", "[[0],2]", "[[0]]"]);
}

/// #5498: a source opens when it is reached and is dropped when it is read, and one that no
/// longer opens reads as empty with its error kept.
#[test]
fn a_source_opens_when_reached_and_a_failed_open_reads_as_empty_5498() {
    let opened = std::rc::Rc::new(std::cell::Cell::new(0));
    let make = |text: &'static str, opened: std::rc::Rc<std::cell::Cell<usize>>| -> Opener {
        Box::new(move || {
            opened.set(opened.get() + 1);
            Ok(Box::new(std::io::Cursor::new(text.as_bytes().to_vec())))
        })
    };
    let failing: Opener = Box::new(|| Err(std::io::Error::other("gone")));
    let mut reader = Reader::from_source(ChunkedSources::new(vec![
        make("[1]\n", std::rc::Rc::clone(&opened)),
        failing,
        make("[2]\n", std::rc::Rc::clone(&opened)),
    ]));
    assert_eq!(opened.get(), 0, "nothing is opened before the first read");
    let first = reader.next_yielded().expect("an input");
    assert_eq!(first.value.to_json(), "[[0],1]");
    assert_eq!(opened.get(), 1);
    let mut rest = Vec::new();
    while let Some(item) = reader.next_yielded() {
        rest.push(item.value.to_json());
    }
    assert_eq!(rest, ["[[0]]", "[[0],2]", "[[0]]"]);
    assert_eq!(opened.get(), 2);
    assert_eq!(
        reader.take_error().map(|e| e.to_string()),
        Some("gone".to_string())
    );
}

/// #5498: a read that fails part-way ends its source there and is kept for the caller.
#[test]
fn a_read_error_ends_the_source_and_is_kept_5498() {
    struct Failing(usize);
    impl std::io::Read for Failing {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("input/output error"));
            }
            self.0 -= 1;
            out[..4].copy_from_slice(b"[1]\n");
            Ok(4)
        }
    }
    let opener: Opener = Box::new(|| Ok(Box::new(std::io::BufReader::new(Failing(1)))));
    let mut reader = Reader::from_source(ChunkedSources::new(vec![opener]));
    let mut values = Vec::new();
    while let Some(item) = reader.next_yielded() {
        values.push(item.value.to_json());
    }
    assert_eq!(values, ["[[0],1]", "[[0]]"]);
    assert_eq!(
        reader.take_error().map(|e| e.to_string()),
        Some("input/output error".to_string())
    );
}

/// #6591: a first event is complete inside its file when what follows cannot change it. A
/// bare token or a half-read string waits for the next file; `[1,` has `[[0],1]` however it
/// goes on, and a fault after the event does not matter.
#[test]
fn a_first_event_completes_in_its_file_when_the_next_file_cannot_change_it_6591() {
    for (text, complete) in [
        ("[1,", true),
        ("[1]", true),
        ("[1,2]\n", true),
        ("1\n", true),
        ("\"s\" ", true),
        ("{\"a\":1,", true),
        ("[,", true),
        ("[1", false),
        ("1", false),
        ("\"ab", false),
        ("{\"a\":", false),
        ("[", false),
        ("", false),
        ("  ", false),
        ("tru", false),
        ("nul", false),
        ("\"ab\\", false),
        ("[1,\"x", true),
        ("[1,tru", true),
    ] {
        assert_eq!(
            first_event_completes_in(text.as_bytes()),
            complete,
            "{text:?}"
        );
    }
    // A first event that ends past the first prefix read (4096 bytes) is found by the doubling.
    let mut long = b"[\"".to_vec();
    long.extend(std::iter::repeat_n(b'x', 10_000));
    assert!(!first_event_completes_in(&long));
    long.extend_from_slice(b"\",");
    assert!(first_event_completes_in(&long));
    // And one past the limit is not read for: the answer is `false`.
    let mut huge = b"[\"".to_vec();
    huge.extend(std::iter::repeat_n(b'x', FIRST_EVENT_PREFIX_LIMIT + 10));
    huge.extend_from_slice(b"\",");
    assert!(!first_event_completes_in(&huge));
}

/// #5498: `--slurp` keeps the location of the last few values only, and of the first error, and
/// reads the same values as the full read.
#[test]
fn a_read_for_slurp_keeps_the_tail_of_the_locations_5498() {
    let events: String = (0..40).map(|n| format!("[{n}]\n")).collect();
    let sources = [(None, events.into_bytes())];
    let (full, slurp) = (read(&sources), read_for_slurp(&sources, false, false));
    let json = |read: &StreamErrorsRead| {
        read.values
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
    };
    assert_eq!(json(&full), json(&slurp));
    assert_eq!(full.inside, slurp.inside);
    // The array is returned by the call that reads to the close, the last file still named.
    assert_eq!(slurp.slurp_at, (0, 40));
    assert_eq!(slurp.locations.len(), SLURP_TAIL);
    assert_eq!(slurp.locations_from, full.values.len() - SLURP_TAIL);
    assert_eq!(slurp.locations[..], full.locations[slurp.locations_from..]);
    assert_eq!(full.locations_from, 0);
    assert!(full.first_fault.is_none() && slurp.first_fault.is_none());
    // The first error's message and location are kept wherever it falls, and a read told to stop
    // there reads no further.
    let broken = [(None, b"[1]\n}\n[2]\n}\n".to_vec())];
    let (full, slurp) = (read(&broken), read_for_slurp(&broken, false, false));
    let stopped = read_for_slurp(&broken, true, false);
    let first = full.first_error.expect("a fault");
    assert_eq!(
        full.first_fault.as_ref().map(|f| f.1),
        Some(full.locations[first])
    );
    assert_eq!(full.first_fault, slurp.first_fault);
    assert_eq!(full.first_fault, stopped.first_fault);
    assert_eq!(stopped.values.len(), first + 1);
    assert!(stopped.values.len() < full.values.len());
}

/// #5498: what jq's `--slurp` loop leaves after its array stays within the locations
/// [`read_for_slurp`] keeps, for the shapes that end a stream in different ways.
#[test]
fn the_values_after_the_slurp_array_fit_the_kept_locations_5498() {
    for stream in [
        "",
        "1",
        "1 2",
        "[1,2]",
        "[1,2]\n",
        "[1,[2]]",
        "{\"a\":1}",
        "{\"a\":[1,2]}",
        "[[1,2],[3]]",
        "[1,2",
        "}",
        "}}}}}}}}}}",
        "[1,2] }",
        "[1,\n}\n}\n}\n]",
        "tru",
        "1 2 3 4 5 6 7 8 9 10 11 12",
        "[]",
        "{}",
        "[[],{}]",
        "\"x\"",
        "[\"a\",\"b\"]\n[\"c\"]",
    ] {
        let read = read_for_slurp(&[(None, stream.as_bytes().to_vec())], false, false);
        assert!(read.inside >= read.locations_from, "{stream:?}");
        assert!(read.values.len() - read.inside <= SLURP_TAIL, "{stream:?}");
    }
}

/// The fast paths (#5498) must build what the checked document parser builds, to the literal:
/// a number keeps its spelling, a string its decoded text.
#[test]
fn the_scalar_fast_paths_agree_with_the_document_parser_5498() {
    let numbers = [
        "0",
        "-0",
        "1",
        "-1",
        "9",
        "10",
        "007",
        "-007",
        "00",
        "1.0",
        "1e2",
        "-1E+2",
        "0.5",
        ".5",
        "-.5",
        "1.",
        "1.50",
        "0e0",
        "1e400",
        "-1e400",
        "1E-400",
        "123456789012345678",
        "-123456789012345678",
        "1234567890123456789",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "100000000000000000000",
        "0.1e1",
        "1e5",
        "1e-5",
        "12345678901234567890.5",
    ];
    let mut compared = 0;
    for text in numbers {
        if !number_is_valid(text.as_bytes()) {
            continue;
        }
        compared += 1;
        let (fast, slow) = (fast_number(text.as_bytes()), materialize(text.as_bytes()));
        assert_eq!(fast.to_json(), slow.to_json(), "{text}");
        assert_eq!(
            core::mem::discriminant(&fast),
            core::mem::discriminant(&slow),
            "{text}"
        );
        assert_eq!(fast.number_str(), slow.number_str(), "{text}");
    }
    // The spellings the document parser tolerates must be among those compared.
    for text in ["007", ".5", "-.5", "1.", "1e400"] {
        assert!(
            number_is_valid(text.as_bytes()),
            "{text} is no longer a valid token"
        );
    }
    assert!(compared >= 25, "only {compared} spellings were compared");
    // Bytes that are not UTF-8 take the substituting path, not the fast one.
    for bytes in [&b"\"a\xffb\""[..], b"\"\x80\"", b"\"\xe3\x81\""] {
        let events = read_one(&[b"[", bytes, b"]"].concat()).values;
        assert_eq!(
            events[0].to_json(),
            format!("[[0],{}]", materialize(bytes).to_json())
        );
    }
    for input in [
        "\"\"",
        "\"abc\"",
        "\"h\u{e9}llo \u{1F600}\"",
        "\"a b\"",
        "\"\\n\"",
        "\"\\u00e9\"",
        "\"\\ud83d\\ude00\"",
        "\"\\\"\"",
    ] {
        let inner = &input[1..input.len() - 1];
        let events = run(&format!("[{input}]"));
        let expected = materialize(input.as_bytes()).to_json();
        assert_eq!(events[0], format!("[[0],{expected}]"), "{inner}");
    }
}

/// #5635: the events a malformed document yielded before its fault, with the lines read.
#[test]
fn the_events_before_a_fault_stop_at_the_first_error_5635() {
    let row = |event: &str, lines| (event.to_string(), lines);
    assert_eq!(
        before_fault("[1,2,3 x]"),
        [row("[[0],1]", 0), row("[[1],2]", 0)]
    );
    // The count is of newlines read, so it is 0 on the first line and goes up with each line.
    assert_eq!(
        before_fault("[1,\n2,\n3 x]\n"),
        [row("[[0],1]", 1), row("[[1],2]", 2)]
    );
    assert_eq!(before_fault("{{\"a\":\"b\"}}"), []);
    // A fault in a later document leaves the earlier ones' events in.
    assert_eq!(
        before_fault("[1]\n[3,x"),
        [row("[[0],1]", 1), row("[[0]]", 1), row("[[0],3]", 1)]
    );
}

#[test]
fn no_events_come_before_a_fault_the_parser_does_not_meet_5635() {
    assert_eq!(before_fault("[1,2]\n"), []);
    assert_eq!(before_fault(""), []);
    // Truncation is a fault at EOF: the events are the ones before it.
    assert_eq!(before_fault("[1,2"), [("[[0],1]".to_string(), 0)]);
}

fn run(input: &str) -> Vec<String> {
    read_one(input.as_bytes())
        .values
        .iter()
        .map(OwnedValue::to_json)
        .collect()
}

#[test]
fn a_truncated_array_reports_the_events_before_it_and_the_path() {
    assert_eq!(
        run("[1,"),
        [
            "[[0],1]",
            r#"["Unfinished JSON term at EOF at line 1, column 3",[1]]"#
        ]
    );
}

#[test]
fn an_object_key_not_yet_read_is_null_in_the_path() {
    assert_eq!(
        run("{"),
        [r#"["Unfinished JSON term at EOF at line 1, column 1",[null]]"#]
    );
}

/// #7966: a NUL outside a string is `Invalid character` at its own column, the token before it
/// checked first, as jq master (fbee8f4, jqlang/jq#3606) reads it; captured from a driver over
/// master's `jv_parse.c` with `JV_PARSE_STREAMING`: `2.5`, NUL, `{}` is `Invalid character at
/// line 1, column 4`, and `tru`, NUL is `Invalid literal at line 1, column 4`. jq 1.7.1 and 1.8.2
/// read the first as `2.5` and `{}` (#5474: the number parser reads the token as a C string),
/// and the second as `Invalid literal at line 2, column 0`, at the newline that ended the token.
#[test]
fn a_nul_outside_a_string_is_invalid_character_7966() {
    assert_eq!(
        run("2.5\u{0}{}\n"),
        [r#"["Invalid character at line 1, column 4",[]]"#]
    );
    assert_eq!(
        run("tru\u{0}\n"),
        [r#"["Invalid literal at line 1, column 4",[]]"#]
    );
}

/// #7966: a NUL in a chunk with no newline is read like any other byte. jq 1.7.1 handed its
/// parser such a chunk only up to the NUL (`1 `, NUL, `2 3` was `1` alone); jq master gives `1`
/// and then `Invalid character at line 1, column 3`, with or without the newline.
#[test]
fn a_nul_in_a_chunk_with_no_newline_is_read_7966() {
    for input in ["1 \u{0}2 3", "1 \u{0}2 3\n"] {
        assert_eq!(
            run(input),
            ["[[],1]", r#"["Invalid character at line 1, column 3",[]]"#],
            "{input:?}"
        );
    }
}

/// #7523, #7807: the slurp loop reads to the close, as jq 1.8.2's does, so the close a last
/// `]` leaves pending is in the array; jq 1.7.1's loop, which a list that ends in a file that
/// failed keeps, closed the array at the read that met the end, leaving the close after it.
#[test]
fn the_slurp_array_closes_at_the_call_that_reads_to_the_close() {
    let one = |text: &[u8], failed_tail| {
        let read = read_for_slurp(&[(None, text.to_vec())], false, failed_tail);
        (read.values.len(), read.inside)
    };
    assert_eq!(one(b"[1,2]", false), (3, 3));
    assert_eq!(one(b"[1,2]", true), (3, 2));
    // A final newline: the close is handed out by a call before the read that meets the end.
    assert_eq!(one(b"[1,2]\n", false), (3, 3));
    assert_eq!(one(b"[1,2]\n", true), (3, 3));
    // Without a slurp loop every value is inside.
    let read = read_one(b"[1,2]");
    assert_eq!((read.values.len(), read.inside), (3, 3));
}

#[test]
fn a_value_yielded_after_the_input_is_closed_has_no_location() {
    let read = read_one(b"[1,2]");
    let lines: Vec<usize> = read.locations.iter().map(|&(_, line)| line).collect();
    assert_eq!(lines, [0, 0, CLOSED]);
    assert_eq!(read.open_at_end, None);
    // A newline-terminated end leaves the input open for the call that finds the end.
    assert_eq!(read_one(b"[1,2]\n").open_at_end, Some(1));
}

#[test]
fn a_token_continues_into_the_next_source() {
    let read = read(&[(Some(0), b"[1".to_vec()), (Some(1), b"2]\n".to_vec())]);
    let events: Vec<String> = read.values.iter().map(OwnedValue::to_json).collect();
    assert_eq!(events, ["[[0],12]", "[[0]]"]);
}

/// Each row's output was captured from `jq --stream-errors -c .` (jq 1.7.1) and covers one of
/// the parser's error arms or an event shape.
#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn every_error_arm_and_event_shape_matches_jq_5474() {
    let rows: &[(&str, &str)] = &[
    ("[1 2]", "[\"Expected separator between values at line 1, column 5\",[0]]\n"),
    ("{[\"a\"]}", "[\"Expected string key after '{', not '[' at line 1, column 2\",[null]]\n"),
    ("{\"x\":\"y\",[\"foo\"]}", "[[\"x\"],\"y\"]\n[\"Expected string key after ',' in object, not '[' at line 1, column 10\",[null]]\n"),
    ("{{\"a\":1}}", "[\"Expected string key after '{', not '{' at line 1, column 2\",[null]]\n"),
    ("{\"x\":\"y\",{\"foo\":\"bar\"}}", "[[\"x\"],\"y\"]\n[\"Expected string key after ',' in object, not '{' at line 1, column 10\",[null]]\n"),
    (":", "[\"':' not as part of an object at line 1, column 1\",[]]\n"),
    ("[1:2]", "[\"':' not as part of an object at line 1, column 3\",[0]]\n"),
    ("{\"a\":1:2}", "[\"Object keys must be strings at line 1, column 7\",[\"a\"]]\n"),
    ("{1:2}", "[\"Object keys must be strings at line 1, column 3\",[null]]\n"),
    ("{\"a\" \"b\"}", "[\"Expected separator between values at line 1, column 8\",[null]]\n"),
    ("1:2", "[\"':' not as part of an object at line 1, column 2\",[]]\n"),
    ("{,}", "[\"Expected value before ',' at line 1, column 2\",[null]]\n"),
    ("{\"a\",1}", "[\"Objects must consist of key:value pairs at line 1, column 5\",[null]]\n"),
    ("[,]", "[\"Expected value before ',' at line 1, column 2\",[0]]\n"),
    (",", "[\"Expected value before ',' at line 1, column 1\",[]]\n"),
    ("[1,,2]", "[[0],1]\n[\"Expected value before ',' at line 1, column 4\",[1]]\n"),
    ("]", "[\"Unmatched ']' at the top-level at line 1, column 1\",[]]\n"),
    ("[1,2,]", "[[0],1]\n[[1],2]\n[\"Expected another array element at line 1, column 6\",[2]]\n"),
    ("{\"a\":[1]]}", "[[\"a\",0],1]\n[[\"a\",0]]\n[\"Unmatched ']' in the middle of an object at line 1, column 9\",[\"a\"]]\n"),
    ("}", "[\"Unmatched '}' at the top-level at line 1, column 1\",[]]\n"),
    ("{\"a\":1,}", "[[\"a\"],1]\n[\"Expected another key:value pair at line 1, column 8\",[null]]\n"),
    ("{\"a\":}", "[\"Missing value in key:value pair at line 1, column 6\",[\"a\"]]\n"),
    ("{\"a\":1]", "[\"Unmatched ']' in the middle of an object at line 1, column 7\",[\"a\"]]\n"),
    ("[}", "[\"Unmatched '}' in the middle of an array at line 1, column 2\",[0]]\n"),
    ("[1}", "[\"Unmatched '}' in the middle of an array at line 1, column 3\",[0]]\n"),
    ("{1}", "[\"Objects must consist of key:value pairs at line 1, column 3\",[null]]\n"),
    ("{\"a\"}", "[\"Objects must consist of key:value pairs at line 1, column 5\",[null]]\n"),
    ("[1,2] }", "[[0],1]\n[[1],2]\n[[1]]\n[\"Unmatched '}' at the top-level at line 1, column 7\",[]]\n"),
    ("\"\\x\"", "[\"Invalid escape at line 1, column 4\",[]]\n"),
    ("\"\\u12\"", "[\"Invalid \\\\uXXXX escape at line 1, column 6\",[]]\n"),
    ("\"\\u12zz\"", "[\"Invalid characters in \\\\uXXXX escape at line 1, column 8\",[]]\n"),
    ("\"\\ud800x\"", "[\"Invalid \\\\uXXXX\\\\uXXXX surrogate pair escape at line 1, column 9\",[]]\n"),
    ("\"\\ud800\\u0041\"", "[\"Invalid \\\\uXXXX\\\\uXXXX surrogate pair escape at line 1, column 14\",[]]\n"),
    ("\"a\tb\"", "[\"Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 5\",[]]\n"),
    ("tru", "[\"Invalid literal at EOF at line 1, column 3\",[]]\n"),
    ("nul", "[\"Invalid literal at EOF at line 1, column 3\",[]]\n"),
    ("1e", "[\"Invalid numeric literal at EOF at line 1, column 2\",[]]\n"),
    ("-", "[\"Invalid numeric literal at EOF at line 1, column 1\",[]]\n"),
    ("\"abc", "[\"Unfinished string at EOF at line 1, column 4\",[]]\n"),
    ("[1,2", "[[0],1]\n[\"Unfinished JSON term at EOF at line 1, column 4\",[1]]\n"),
    ("[[]]", "[[0],[]]\n[[0]]\n"),
    ("{\"a\":{}}", "[[\"a\"],{}]\n[[\"a\"]]\n"),
    ("[[1],[2]]", "[[0,0],1]\n[[0,0]]\n[[1,0],2]\n[[1,0]]\n[[1]]\n"),
    ("{\"a\":[]}", "[[\"a\"],[]]\n[[\"a\"]]\n"),
    ("{\"a\":{\"b\":[]}}", "[[\"a\",\"b\"],[]]\n[[\"a\",\"b\"]]\n[[\"a\"]]\n"),
    ("[{}]", "[[0],{}]\n[[0]]\n"),
    ("{\"a\":1,\"b\":[2,3]}", "[[\"a\"],1]\n[[\"b\",0],2]\n[[\"b\",1],3]\n[[\"b\",1]]\n[[\"b\"]]\n"),
    ("\"\\ud83d\\ude00\"", "[[],\"😀\"]\n"),
    ];
    for (input, want) in rows {
        let got: String = run(input).iter().map(|line| format!("{line}\n")).collect();
        assert_eq!(got, *want, "{input:?}");
    }
}

#[test]
fn an_empty_source_is_a_refill_that_hands_out_what_the_last_byte_left() {
    // `[1]` leaves its close pending after the last byte; the empty source after it is the
    // call that hands it out, at that source's own position.
    let read = read(&[(Some(0), b"[1]".to_vec()), (Some(1), Vec::new())]);
    let events: Vec<String> = read.values.iter().map(OwnedValue::to_json).collect();
    assert_eq!(events, ["[[0],1]", "[[0]]"]);
    assert_eq!(read.locations, [(0, 0), (1, 0)]);
    assert_eq!(read.inside, 2);
    // An empty input has no value, and nothing to slurp.
    assert_eq!(read_one(b"").values.len(), 0);
}

/// #5498: handing the inputs out one at a time ends in the state the batch read reported.
#[test]
fn a_reader_pulled_one_input_at_a_time_ends_as_the_batch_read_does() {
    let sources = vec![
        (Some(0), b"[1,2]\n{\"a\" 2}\n[3".to_vec()),
        (Some(1), b"]\n4 5\n".to_vec()),
    ];
    let batch = read(&sources);
    let mut reader = Reader::new(&sources);
    let mut pulled = Vec::new();
    while let Some(item) = reader.next() {
        pulled.push(item);
    }
    let end = reader.end();
    assert_eq!(pulled.len(), batch.values.len());
    for (i, (value, location)) in pulled.iter().enumerate() {
        assert_eq!(value.to_json(), batch.values[i].to_json());
        assert_eq!(*location, batch.locations[i]);
    }
    assert_eq!(end.inside, batch.inside);
    assert_eq!(end.slurp_at, batch.slurp_at);
    assert_eq!(end.open_at_end, batch.open_at_end);
    assert_eq!(end.first_error, batch.first_error);
    assert!(reader.next().is_none(), "a finished reader stays finished");
}

/// #7260, #7987: the reader runs the model one read at a time, so it holds no more than one
/// read's events, and every event still comes out, in order, where it did.
#[test]
fn a_reader_holds_one_read_of_events_7260() {
    let line = format!(
        "[{}]\n",
        (0..400)
            .map(|i| format!("{{\"k\":{i}}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(line.len() < 4095, "one read");
    let lines = line.repeat(3);
    let sources = vec![(Some(0), lines.into_bytes())];
    let mut reader = Reader::new(&sources);
    let mut got = Vec::new();
    while let Some((value, at)) = reader.next() {
        assert!(
            reader.pending.len() <= 801,
            "{} pending",
            reader.pending.len()
        );
        got.push((value.to_json(), at));
    }
    // What `jq -c --stream .` prints for the line, every event at the line it ends.
    let mut expected = Vec::new();
    for n in 1..=3 {
        expected.extend(
            (0..400)
                .flat_map(|i| [format!(r#"[[{i},"k"],{i}]"#), format!(r#"[[{i},"k"]]"#)])
                .map(|event| (event, (0, n))),
        );
        expected.push(("[[399]]".to_string(), (0, n)));
    }
    assert_eq!(got, expected);
}

/// #5498: a reader that has handed out one input has read the sources that completed it and
/// no more, and holds none of the values after it.
#[test]
fn a_reader_feeds_the_parser_only_as_far_as_the_input_asked_for() {
    let lines: String = (0..5000).map(|i| format!("[{i}]\n")).collect();
    let sources = vec![(Some(0), lines.into_bytes())];
    let total = sources[0].1.len();
    let mut reader = Reader::new(&sources);
    let (first, _) = reader.next().expect("a first input");
    assert_eq!(first.to_json(), "[[0],0]");
    let (_, read) = reader.session.stands();
    assert!(read < 64, "{read} of {total} bytes read");
    // `[0]` completed two events (the leaf and the close); the second waits in the queue.
    assert_eq!(reader.pending.len(), 1);
    assert_eq!(reader.next().expect("the close").0.to_json(), "[[0]]");
    assert!(reader.session.stands().1 < 64);
    // Reading on to the end hands out every event and then nothing.
    let mut count = 2;
    while reader.next().is_some() {
        count += 1;
    }
    assert_eq!(count, 10_000);
    assert!(reader.next().is_none(), "a finished reader stays finished");
}

/// #6005: the faults jq's slurp loop meets come before the array, the array holds the events on
/// both sides of a fault, and what the loop left for the calls after it comes out in order.
#[test]
fn a_deferred_slurp_sets_the_faults_apart_from_the_events_6005() {
    let read = |streams: &[&[u8]]| {
        let sources: Vec<(Option<usize>, Vec<u8>)> = streams
            .iter()
            .enumerate()
            .map(|(i, bytes)| (Some(i), bytes.to_vec()))
            .collect();
        // jq 1.7.1's reads, which a list that ends in a file that did not open keeps.
        read_for_deferred_slurp(&sources, true)
    };
    let shape = |read: &DeferredSlurp| {
        let after: Vec<String> = read
            .after
            .iter()
            .map(|item| match item {
                Afterwards::Value(_, _) => "value".to_string(),
                Afterwards::Fault(message, _) => message.clone(),
            })
            .collect();
        (read.array.len(), read.before.len(), after)
    };
    // Nothing to read: an empty array.
    assert_eq!(shape(&read(&[b""])), (0, 0, vec![]));
    // A clean stream is the array, and the close of the last container that jq 1.7.1's loop
    // still held when it closed the array.
    assert_eq!(shape(&read(&[b"1 [2]"])), (2, 0, vec!["value".to_string()]));
    // jq 1.8 puts that close in the array (#7523), unless the list ends in a file that did not
    // open.
    let sources = vec![(Some(0), b"1 [2]".to_vec())];
    assert_eq!(
        shape(&read_for_deferred_slurp(&sources, false)),
        (3, 0, vec![])
    );
    // A fault in the middle comes before the array, which holds the events around it.
    assert_eq!(shape(&read(&[b"1 2 }\n3"])), (3, 1, vec![]));
    // Two faults are two calls before the array.
    assert_eq!(shape(&read(&[b"1 }\n2 }\n3"])), (3, 2, vec![]));
    // A fault at the end of the stream is the call after the array, in jq 1.7.1.
    let eof = read(&[b"1 [2,"]);
    assert_eq!(eof.array.len(), 2);
    assert_eq!(eof.before.len(), 0);
    assert!(
        matches!(eof.after.as_slice(), [Afterwards::Fault(m, _)] if m.starts_with("Unfinished JSON term"))
    );
    // jq 1.8 meets that fault before the array closes (#7807): it is raised first.
    let sources = vec![(Some(0), b"1 [2,".to_vec())];
    assert_eq!(
        shape(&read_for_deferred_slurp(&sources, false)),
        (2, 1, vec![])
    );
    // Only faults: an empty array, and each fault before it.
    assert_eq!(shape(&read(&[b"}\n}"])), (0, 2, vec![]));
}

/// #7567: every event of a deep path shares the parser's, so the closing events of a document
/// nested `n` deep cost `O(n)` in all. A path copied per event, as it was (and still is below
/// `SHARE_PATH_FROM`), holds its storage alone, which `is_shared` tells apart; the events
/// themselves are unchanged.
#[test]
fn the_events_of_a_deep_document_share_one_path_7567() {
    let depth = 200;
    let text = format!("{}{}\n", "[".repeat(depth), "]".repeat(depth));
    let read = read(&[(None, text.into_bytes())]);
    let paths: Vec<&ArrayVec> = read
        .values
        .iter()
        .map(|event| match event.as_array().and_then(|e| e.first()) {
            Some(OwnedValue::Array(path)) => path,
            other => panic!("an event's path, not {other:?}"),
        })
        .collect();
    // The empty innermost array as a leaf, then a close at every level but the innermost
    // (jq 1.7.1: `[[[]]]` is `[[0,0],[]]`, `[[0,0]]`, `[[0]]`).
    assert_eq!(paths.len(), depth);
    assert_eq!(paths[0].len(), depth - 1);
    for (at, path) in paths.iter().enumerate() {
        assert_eq!(path.len(), depth - at.max(1), "event {at}");
        assert!(
            path.iter().all(|step| *step == OwnedValue::Int(0)),
            "event {at}"
        );
        // From `SHARE_PATH_FROM` deep the events share the path; a shallower one is a copy
        // of its own, as every path was before, so shallow streams take the old code.
        assert_eq!(
            path.is_shared(),
            path.len() >= SHARE_PATH_FROM,
            "event {at}, {} deep",
            path.len()
        );
    }
    assert_eq!(
        read_values("[[[]]]"),
        strings(&["[[0,0],[]]", "[[0,0]]", "[[0]]"])
    );
    // jq 1.7.1: `jq -c --stream . <<< '{"a":{"b":[1,{"c":2}]}}'`.
    let read_obj = read_values(r#"{"a":{"b":[1,{"c":2}]}}"#);
    assert_eq!(
        read_obj,
        strings(&[
            r#"[["a","b",0],1]"#,
            r#"[["a","b",1,"c"],2]"#,
            r#"[["a","b",1,"c"]]"#,
            r#"[["a","b",1]]"#,
            r#"[["a","b"]]"#,
            r#"[["a"]]"#,
        ])
    );
}

fn read_values(text: &str) -> Vec<String> {
    read(&[(None, text.as_bytes().to_vec())])
        .values
        .iter()
        .map(OwnedValue::to_json)
        .collect()
}

/// #7987 step 9b: this reader, the routes' own, against the vendored jq 1.7.1 C reader over
/// generated streams, from the case file `reader_model`'s
/// `the_streaming_parser_reads_as_jq_1_7_1s_own_7987` reads (`STREAM_ORACLE=cases.jsonl`,
/// `STREAM_ORACLE_SEQ=1` for `--seq`, `STREAM_ORACLE_ERRORS=1` for `--stream-errors`,
/// `STREAM_ORACLE_CHUNKED=1` for files read as they are reached, #8114): every input with its
/// `input_filename` and `input_line_number`, as the materializer builds it. It prints a census
/// and fails on a case that differs outside E2's NUL, #7522's NaN payload and, under `--seq`,
/// #7718's reading of every record.
#[test]
#[ignore = "reads a case file written by the vendored C reader; set STREAM_ORACLE"]
fn the_reader_reads_as_jq_1_7_1s_own_7987() {
    let Some(path) = std::env::var_os("STREAM_ORACLE") else {
        return;
    };
    let seq = std::env::var_os("STREAM_ORACLE_SEQ").is_some();
    let errors = std::env::var_os("STREAM_ORACLE_ERRORS").is_some();
    let chunked = std::env::var_os("STREAM_ORACLE_CHUNKED").is_some();
    let text = std::fs::read_to_string(path).expect("the case file");
    let (mut same, mut differ, mut nul, mut payload, mut seq_rs) = (0, 0, 0, 0, 0);
    let mut items = 0;
    let mut shown = 0;
    for line in text.lines() {
        let case: serde_json::Value = serde_json::from_str(line).expect("a case");
        let files: Vec<Vec<u8>> = case["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|hex| {
                let hex = hex.as_str().expect("hex").as_bytes();
                hex.chunks(2)
                    .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                    .collect()
            })
            .collect();
        let want: Vec<String> = case["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| {
                let item = item.as_array().expect("an item");
                let file = item[2]
                    .as_str()
                    .map_or_else(|| "null".to_string(), str::to_string);
                format!(
                    "{} {} {} {}",
                    item[0].as_str().unwrap(),
                    item[1].as_str().unwrap(),
                    file,
                    item[3]
                )
            })
            .collect();
        let sources: Vec<(Option<usize>, Vec<u8>)> = files
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, f)| (Some(i), f))
            .collect();
        // #8114: `STREAM_ORACLE_CHUNKED=1` reads the files as the routes that read one read at a
        // time do (`--seq --stream` among them), through `ChunkedSources`.
        let source: Box<dyn StreamSource> = if chunked {
            let openers: Vec<Opener> = files
                .iter()
                .cloned()
                .map(|file| -> Opener {
                    Box::new(move || {
                        Ok(Box::new(std::io::Cursor::new(file)) as Box<dyn std::io::BufRead>)
                    })
                })
                .collect();
            Box::new(ChunkedSources::new(openers))
        } else {
            Box::new(MemorySources::new(sources.clone()))
        };
        let mut reader = Reader::from_source_in(source, ReadMode { seq });
        let mut got: Vec<String> = Vec::new();
        while got.len() < 3000 {
            let Some(input) = reader.next_yielded() else {
                break;
            };
            let (kind, text) = match input.error {
                Some(message) if !errors || input.raised => ("E", message),
                _ => ("V", input.value.to_json()),
            };
            let (file, line) = match input.location {
                (_, CLOSED) => (String::from("null"), 0),
                (file, line) => (format!("f{file}"), line),
            };
            let row = format!("{kind} {text} {file} {line}");
            if input.raised {
                // `Malformed BOM` is every later answer too.
                while got.len() < want.len().max(1) {
                    got.push(row.clone());
                }
                break;
            }
            got.push(row);
        }
        items += want.len();
        let stream: Vec<u8> = files.concat();
        if got == want {
            same += 1;
        } else if stream.contains(&0) {
            nul += 1;
        } else if stream
            .windows(4)
            .any(|w| w[..3] == *b"nan" && w[3].is_ascii_digit())
        {
            payload += 1;
        } else if seq {
            // #7718: jq 1.7.1 stops at an RS in its last buffer; the profile reads every record.
            seq_rs += 1;
        } else {
            differ += 1;
            if shown < 8 {
                shown += 1;
                let at = got.iter().zip(&want).take_while(|(a, b)| a == b).count();
                eprintln!(
                    "case {:?}\n  first difference at {at}: reader {:?} / jq {:?}",
                    files
                        .iter()
                        .map(|f| String::from_utf8_lossy(f).into_owned())
                        .collect::<Vec<_>>(),
                    got.get(at),
                    want.get(at)
                );
            }
        }
    }
    eprintln!(
        "same {same}, differ {differ}, with a NUL (E2) {nul}, with a NaN payload (#7522) \
             {payload}, --seq otherwise (#7718) {seq_rs}, jq items {items}"
    );
    assert_eq!(differ, 0);
}
