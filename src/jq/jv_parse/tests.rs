std::thread_local! {
    /// [`super::runs_on`]'s answer is `false` on this thread while set.
    pub(super) static RUNS_OFF: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}
use super::*;
use crate::jq::parse_message::jq_parse_message;
use crate::jq::{jq_stream_fault, jq_stream_fault_offset, JQ_MAX_PARSING_DEPTH};

/// Every value and the first fault of `text` read as one stream, from `(line, column)` with
/// the mark already decided, in `chunk`-byte buffers.
fn stream(text: &[u8], line: usize, column: usize, chunk: usize) -> (Vec<Span>, Option<Fault>) {
    let sync = ParserSync {
        line,
        column,
        bom: BOM_DONE,
        ..ParserSync::start(false)
    };
    let mut parser: JvParser<'_> = JvParser::resume(sync, false, JQ_MAX_PARSING_DEPTH, 0);
    let pieces: Vec<&[u8]> = if text.is_empty() {
        vec![text]
    } else {
        text.chunks(chunk).collect()
    };
    let mut values = Vec::new();
    for (i, piece) in pieces.iter().enumerate() {
        parser.set_buf(piece, i + 1 < pieces.len());
        loop {
            match parser.next() {
                Next::Value(span) => values.push(span),
                Next::Fault(fault) => return (values, Some(fault)),
                Next::None => break,
            }
        }
    }
    (values, None)
}

/// Every text [`jq_parse_message`]'s tests pin (`parse_message.rs`, #5309, #5804, #7966), read
/// by both: the port and the imitation it is to replace word every fault alike.
const ONE_TEXT_ROWS: &[&str] = &[
    "\u{fffd}",
    "\u{fffd}e",
    "\u{f000}",
    "\u{ffff}1",
    "\u{fec0}",
    "\u{e000}1",
    "1",
    "\u{feff}\u{feff}",
    "\0",
    "1\0",
    "12\u{0}3",
    "[1\0x,2]\n",
    "[1,\0 2]",
    "true\0",
    "{\"a\":1\0}",
    "{\"a\"\0:1}",
    "[1,\n2\0]",
    "1.5\0",
    "nan\0",
    "tr\0ue",
    "-\0",
    "[[1]1\0]",
    "1 2\0",
    "\"a\0b\"",
    "a,b",
    "a b",
    "a",
    "nul",
    "truee",
    "1 2",
    "true false",
    "[1,",
    "{",
    "[1,]",
    "{\"a\":1,}",
    "{\"a\" 1}",
    "[1 2]",
    "{\"a\":}",
    "}",
    "{]",
    "[1}",
    "1,2",
    "1:2",
    "\"abc",
    "\"a\\x\"",
    "a\n,b",
    "\u{feff}\u{feff}1",
    "",
    " ",
    " [1, {\"a\": \"b\"}] ",
    "null",
    "-Infinity",
    "nan",
    "\u{feff}[1]",
    "{}",
    ".5",
    "1.e5",
    "\"\\ud83d\\ude00\"",
    "[1[",
    "[1:",
    "{1:",
    "{\"a\",",
    "1 2[",
    "1e",
    "1e+",
    ".",
    "\"a\\n\\/\\u00e9\\ud83d\\ude00\" 1",
    "1e+5",
    "-1E-5",
    "\"\\ud800\"",
    "\"\\u12\"",
    "\"\\u12zz\"",
    "\"a\u{1}\"",
];

/// The streams [`jq_stream_fault`]'s tests pin (#5555, #7966), as `(chunks, line, column)`.
const STREAM_ROWS: &[(&[&str], usize, usize)] = &[
    (&[], 1, 0),
    (&[" \n"], 1, 0),
    (&["1 2 [3] {\"a\":4}\n"], 1, 0),
    (&["1 [2,"], 1, 0),
    (&["1\n2\n", "3\n{\"a\":1,}\n"], 1, 0),
    (&["[1,", "2]"], 1, 0),
    (&["}"], 3, 4),
    (&["ul\n"], 1, 0),
    (&["1 \0 2"], 1, 0),
    (&["1\n  \0"], 1, 0),
    (&["{\"a\":1} [2]"], 1, 0),
    (&["[1 2]"], 1, 0),
    (&["{\"a\" 1}\n"], 1, 0),
    (&["1\n2]"], 1, 0),
    (&["tru "], 1, 0),
    (&["]"], 7, 3),
];

/// ADR-0033 step 3: the port agrees with `parse_message.rs`'s fault messages on every text its
/// tests pin, one text at a time (`fromjson`) and as a stream.
#[test]
fn the_port_words_every_pinned_fault_as_parse_message_does_7987() {
    for text in ONE_TEXT_ROWS {
        assert_eq!(
            jv_parse_sized_message(text.as_bytes(), JQ_MAX_PARSING_DEPTH),
            jq_parse_message(text.as_bytes()),
            "{text:?}"
        );
    }
    for depth in [255, 256, 257] {
        for text in ["[".repeat(depth), "{\"a\":".repeat(depth.div_ceil(2))] {
            assert_eq!(
                jv_parse_sized_message(text.as_bytes(), JQ_MAX_PARSING_DEPTH),
                jq_parse_message(text.as_bytes()),
                "{text:?}"
            );
        }
    }
    for &(chunks, line, column) in STREAM_ROWS {
        let text = chunks.concat();
        let want = jq_stream_fault(chunks.iter().map(|c| c.as_bytes()), line, column);
        for size in [1, 2, 7, 4096] {
            let (_, fault) = stream(text.as_bytes(), line, column, size);
            assert_eq!(fault.map(|f| f.message()), want, "{chunks:?} in {size}s");
        }
    }
    assert_eq!(jq_stream_fault_offset(b"[] \0"), Some(3));
    assert_eq!(stream(b"[] \0", 1, 0, 2).1.map(|f| f.offset), Some(3));
}

/// The span of each value is its text in the stream, a bare token ending before its
/// delimiter, whatever the buffers it was fed in.
#[test]
fn each_value_is_handed_back_as_its_span_in_the_stream_7987() {
    let text = b" 12 \"a\\\"b\"[1,{\"k\":[]}]\ntrue{}\t-1.5e3 null";
    let want: Vec<&[u8]> = vec![
        b"12",
        b"\"a\\\"b\"",
        b"[1,{\"k\":[]}]",
        b"true",
        b"{}",
        b"-1.5e3",
        b"null",
    ];
    for size in 1..=text.len() {
        let (values, fault) = stream(text, 1, 0, size);
        assert_eq!(fault, None);
        let texts: Vec<&[u8]> = values.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(texts, want, "{size}");
    }
    // A whole mark is skipped and counted in the offsets, not in the column.
    let mut parser: JvParser<'_> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
    parser.set_buf(b"\xEF\xBB\xBF[7] x", false);
    assert_eq!(parser.next(), Next::Value(Span { start: 3, end: 6 }));
    let Next::Fault(fault) = parser.next() else {
        panic!("a fault");
    };
    assert_eq!(
        (fault.message(), fault.offset),
        (
            String::from("Invalid numeric literal at EOF at line 1, column 5"),
            8
        )
    );
}

/// The mark is matched a byte at a time across buffers; a prefix followed by another byte is
/// `Malformed BOM` on every call, and under `--seq` a reset on every call instead.
#[test]
fn the_mark_is_matched_across_buffers_7987() {
    let mut parser: JvParser<'_> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
    for piece in [&b"\xEF"[..], b"\xBB", b"\xBF1 "] {
        parser.set_buf(piece, true);
        if piece.len() == 1 {
            assert_eq!(parser.next(), Next::None);
        }
    }
    assert_eq!(parser.next(), Next::Value(Span { start: 3, end: 4 }));
    let mut parser: JvParser<'_> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
    parser.set_buf(b"\xEF\xBB", true);
    assert_eq!(parser.next(), Next::None);
    parser.set_buf(b"1\n", false);
    for _ in 0..3 {
        let Next::Fault(fault) = parser.next() else {
            panic!("a fault");
        };
        assert_eq!(
            (fault.message(), fault.offset),
            (String::from("Malformed BOM"), 2)
        );
    }
    assert_eq!(parser.remaining(), 2);
    assert!(parser.malformed_bom());
    // `--seq`: the malformed mark resets the parser on every call and reading goes on; the RS
    // after the reset ends an empty record.
    let mut parser: JvParser<'_> = JvParser::new(true, JQ_MAX_PARSING_DEPTH);
    parser.set_buf(b"\xEF\xBB\x1e1 ", false);
    assert_eq!(parser.next(), Next::None);
    assert_eq!(parser.remaining(), 2);
    assert_eq!(parser.next(), Next::Value(Span { start: 3, end: 4 }));
}

/// `--seq`: the parser waits for the first RS, a fault not on an RS is `(need RS to resync)`
/// and the reset after it undoes the wait, and an RS checks what it cuts.
#[test]
fn seq_reads_records_by_jv_parse_c_7987() {
    let read = |text: &[u8]| {
        let mut parser: JvParser<'_> = JvParser::new(true, JQ_MAX_PARSING_DEPTH);
        parser.set_buf(text, false);
        let mut out = Vec::new();
        loop {
            match parser.next() {
                Next::Value(span) => {
                    out.push(String::from_utf8_lossy(&text[span.start..span.end]).into_owned());
                }
                Next::Fault(fault) => out.push(fault.message()),
                Next::None if parser.remaining() > 0 => out.push(String::from("<empty>")),
                Next::None => break,
            }
        }
        out
    };
    // An RS after a value and white space ends an empty record (`OK` with no value).
    assert_eq!(read(b"x\x1e1\n\x1e[2]\n"), ["1", "<empty>", "[2]"]);
    assert_eq!(
        read(b"\x1e} 5\n"),
        ["Unmatched '}' at line 1, column 2 (need RS to resync)", "5"]
    );
    assert_eq!(
        read(b"\x1e12\x1e3 "),
        [
            "Potentially truncated top-level numeric value at line 1, column 4",
            "3"
        ]
    );
    assert_eq!(
        read(b"\x1e[1\x1e2 "),
        ["Truncated value at line 1, column 4", "2"]
    );
    assert_eq!(read(b"\x1e1 \x1e\x1e2 "), ["1", "<empty>", "<empty>", "2"]);
    assert_eq!(
        read(b"\x1e12"),
        ["Potentially truncated top-level numeric value at EOF at line 1, column 3"]
    );
    assert_eq!(
        read(b"\x1e[1\0"),
        ["Invalid character at line 1, column 4 (need RS to resync)"]
    );
    assert_eq!(
        read(b"ab"),
        ["Unfinished abandoned text at EOF at line 1, column 2"]
    );
}

/// An [`Events`] parser's answers over `pieces` (each a buffer, the last one final), each
/// event as `path=leaf` (`path` alone for a close) and each fault as its message `@path`.
fn events(pieces: &[&[u8]]) -> Vec<String> {
    let stream: Vec<u8> = pieces.concat();
    let mut parser: JvParser<'_, Events> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
    let mut out = Vec::new();
    for (i, piece) in pieces.iter().enumerate() {
        parser.set_buf(piece, i + 1 < pieces.len());
        loop {
            let next = parser.next();
            let path: Vec<String> = parser
                .event_path()
                .map(|step| match step {
                    Step::Index(index) => format!("{index}"),
                    Step::Key(key) => format!("{:?}", String::from_utf8_lossy(key)),
                    Step::Null => String::from("null"),
                })
                .collect();
            let path = format!("[{}]", path.join(","));
            match next {
                Next::Value(Event { leaf: None }) => out.push(path),
                Next::Value(Event { leaf: Some(leaf) }) => {
                    let text = match leaf {
                        Leaf::String(span) | Leaf::Scalar(span) => {
                            String::from_utf8_lossy(&stream[span.start..span.end]).into_owned()
                        }
                        Leaf::EmptyArray => String::from("[]"),
                        Leaf::EmptyObject => String::from("{}"),
                    };
                    out.push(format!("{path}={text}"));
                }
                Next::Fault(fault) if fault.place == FaultPlace::Bom => {
                    out.push(fault.message());
                    return out;
                }
                Next::Fault(fault) => out.push(format!("{}@{path}", fault.message())),
                Next::None => break,
            }
        }
    }
    out
}

/// #7987 step 9: `stream_token` hands back jq's `tostream` events, a leaf with its path and
/// each container's close after its last element, with the leaf as its text in the stream.
#[test]
fn the_streaming_parser_hands_back_tostream_events_7987() {
    assert_eq!(
        events(&[b"[1,[2,3]] {\"a\":1}\n\"s\" [] {\"b\":{}}"]),
        [
            "[0]=1",
            "[1,0]=2",
            "[1,1]=3",
            "[1,1]",
            "[1]",
            "[\"a\"]=1",
            "[\"a\"]",
            "[]=\"s\"",
            "[]=[]",
            "[\"b\"]={}",
            "[\"b\"]",
        ]
    );
    // Keys keep their bytes as written; the caller decodes them.
    assert_eq!(
        events(&[b"{\"a\\\"b\":[true],\"c\":null}"]),
        [
            "[\"a\\\\\\\"b\",0]=true",
            "[\"a\\\\\\\"b\",0]",
            "[\"c\"]=null",
            "[\"c\"]"
        ]
    );
    // The same events whatever the buffers, a token or a key cut across them included.
    let text = b"{\"key\":[10,\"xy\",{\"k\":-2.5}],\"z\":[]} 7 \"s\"";
    let whole = events(&[text]);
    for size in 1..=text.len() {
        let pieces: Vec<&[u8]> = text.chunks(size).collect();
        assert_eq!(events(&pieces), whole, "{size}");
    }
}

/// The close of a container whose last element is a scalar comes a call later (`p->output`
/// keeps `[path]`): the parser holds it, so it is not at a sync point until it is handed back.
#[test]
fn a_closing_event_is_pending_until_the_next_call_7987() {
    let mut parser: JvParser<'_, Events> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
    parser.set_buf(b"[1]", true);
    assert!(matches!(
        parser.next(),
        Next::Value(Event { leaf: Some(_) })
    ));
    assert_eq!(parser.remaining(), 0);
    assert_eq!(parser.sync(), None, "the close is pending");
    parser.set_buf(b"\n", false);
    assert_eq!(parser.next(), Next::Value(Event { leaf: None }));
    assert!(parser.event_path().eq([Step::Index(0)]));
    assert_eq!(parser.next(), Next::None);
    assert!(parser.sync().is_some());
    // An empty container and a container closed after a container leave nothing pending.
    for text in [&b"[]"[..], b"[[1]]", b"{\"a\":{}}"] {
        let mut parser: JvParser<'_, Events> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
        parser.set_buf(text, true);
        while !matches!(parser.next(), Next::None) {}
        assert!(parser.sync().is_some(), "{text:?}");
    }
}

/// A fault keeps the path it was raised at (what `--stream-errors` reports), with `null` for
/// a key not read yet, and the rest of the buffer is thrown away; `stream_token` has no depth
/// limit and its own words for the faults `parse_token` words otherwise.
#[test]
fn a_streaming_fault_names_its_path_7987() {
    assert_eq!(
        events(&[
            b"[1,{\"a\":2,\"b\":}\n",
            b"[3,[4 5]]\n",
            b"{\"x\",}\n",
            b"]"
        ]),
        [
            "[0]=1",
            "[1,\"a\"]=2",
            // Captured from jq 1.7.1 (`--stream-errors`): the newline of a line whose rest
            // is thrown away is never counted, so the line stays 1.
            "Missing value in key:value pair at line 1, column 15@[1,\"b\"]",
            "[0]=3",
            "Expected separator between values at line 1, column 23@[1,0]",
            "Objects must consist of key:value pairs at line 1, column 28@[null]",
            "Unmatched ']' at the top-level at line 1, column 29@[]",
        ]
    );
    let deep = [&b"["[..]].repeat(300).concat();
    let closes = [&b"]"[..]].repeat(300).concat();
    let got = events(&[&deep, &closes]);
    assert_eq!(got.len(), 300, "an empty array leaf and a close per level");
    assert!(got[0].ends_with("=[]"));
    assert_eq!(
        events(&[b"\xef1"]),
        ["Malformed BOM"],
        "the mark breaks off as in the plain parser"
    );
    assert_eq!(
        events(&[b"[1}"]),
        ["Unmatched '}' in the middle of an array at line 1, column 3@[0]"]
    );
}

/// Every answer of a parser of either token function, under `--seq` or not, over `pieces` (each
/// a buffer, the last one final): values with their spans or events with their paths, faults with
/// their positions, and the parser's state when it is read through.
fn transcript<T: Tokens>(
    pieces: &[&[u8]],
    seq: bool,
    path: impl Fn(&JvParser<'_, T>) -> String,
) -> Vec<String>
where
    T::Done: core::fmt::Debug,
{
    let mut parser: JvParser<'_, T> = JvParser::new(seq, JQ_MAX_PARSING_DEPTH);
    let mut out = Vec::new();
    for (i, piece) in pieces.iter().enumerate() {
        parser.set_buf(piece, i + 1 < pieces.len());
        loop {
            match parser.next() {
                Next::Value(done) => out.push(format!("{done:?} {}", path(&parser))),
                Next::Fault(fault) if fault.place == FaultPlace::Bom && !seq => {
                    out.push(fault.message());
                    return out;
                }
                Next::Fault(fault) => {
                    out.push(format!("{fault:?} {} {}", fault.message(), path(&parser)));
                }
                Next::None if parser.remaining() == 0 => break,
                // `--seq`: an RS that ended an empty record, with bytes left.
                Next::None => out.push(String::from("none")),
            }
            if out.len() > 2000 {
                return out;
            }
        }
        out.push(format!("@{} {:?}", parser.remaining(), parser.sync()));
    }
    out
}

/// #7987 step 9b: the runs `next` reads at once (a string's plain bytes, white space, a token's
/// literal bytes) give what `scan` gives one byte at a time, for both token functions, with and
/// without `--seq`, whatever the buffers: every answer, its span, its path, its position, and
/// the parser's state at the end of each buffer.
#[test]
fn the_runs_read_at_once_are_what_scan_reads_7987() {
    const PIECES: &[&[u8]] = &[
        b" ",
        b"   ",
        b"\n",
        b"\t\r\n  ",
        b"1",
        b"-2.5e3",
        b"12345",
        b"true",
        b"nul",
        b"null",
        b"tru",
        b"\"",
        b"\"abc\"",
        b"\"a\\\"b\"",
        b"\"\\u00e9x\"",
        b"\"line\nbreak\"",
        b"\"\x1e\"",
        b"\x1e",
        b"\0",
        b"\"a\0b\"",
        b"[",
        b"]",
        b"{",
        b"}",
        b":",
        b",",
        b"\"k\":",
        b"[1,2]",
        b"{\"a\":1}",
        b"\xef\xbb\xbf",
        b"\xef",
        b"\xff",
        b"nan",
        b"1e",
        b"x",
        b"\"\xc3(\"",
        b"[[]]",
        b"{}",
        b"[]",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let event_path = |parser: &JvParser<'_, Events>| -> String {
        format!(
            "{:?} {:?}",
            parser.event_path().collect::<Vec<_>>(),
            parser.leaf_text()
        )
    };
    let mut compared = 0;
    for _ in 0..1500 {
        let mut text = Vec::new();
        for _ in 0..=next(14) {
            text.extend_from_slice(PIECES[next(PIECES.len())]);
        }
        let cuts: Vec<Vec<&[u8]>> = vec![
            vec![&text[..]],
            text.chunks(1).collect(),
            text.chunks(next(7) + 2).collect(),
        ];
        for seq in [false, true] {
            let values = |pieces: &[&[u8]]| transcript::<Values>(pieces, seq, |_| String::new());
            let events = |pieces: &[&[u8]]| transcript::<Events>(pieces, seq, event_path);
            for pieces in &cuts {
                let (runs_v, runs_e) = (values(pieces), events(pieces));
                RUNS_OFF.with(|off| off.set(true));
                let (bytes_v, bytes_e) = (values(pieces), events(pieces));
                RUNS_OFF.with(|off| off.set(false));
                let shown = String::from_utf8_lossy(&text);
                assert_eq!(runs_v, bytes_v, "{shown:?} seq={seq} values");
                assert_eq!(runs_e, bytes_e, "{shown:?} seq={seq} events");
                compared += 1;
            }
        }
    }
    assert_eq!(compared, 1500 * 2 * 3);
}

#[test]
fn find_string_special_matches_scalar_all_bytes_and_lanes() {
    let naive = |bytes: &[u8]| -> usize {
        bytes
            .iter()
            .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
            .unwrap_or(bytes.len())
    };
    for len in 0..=24 {
        let plain = vec![b'a'; len];
        assert_eq!(find_string_special(&plain), len);
        let high = vec![0x80u8; len];
        assert_eq!(find_string_special(&high), len);
        let high_ff = vec![0xffu8; len];
        assert_eq!(find_string_special(&high_ff), len);
    }
    // Exhaustively test every byte value 0..=255 at every lane position 0..17
    // with both ASCII and high-bit surrounding bytes to verify borrow isolation.
    for fill in [b'a', 0x20u8, 0x7fu8, 0x80u8, 0xffu8] {
        for pos in 0..17 {
            for byte in 0u8..=255 {
                let mut buf = vec![fill; 20];
                buf[pos] = byte;
                assert_eq!(
                    find_string_special(&buf),
                    naive(&buf),
                    "fill=0x{fill:02x} pos={pos} byte=0x{byte:02x}"
                );
            }
        }
    }
}

/// #9856: vectorized `WaitingForRs` scan matches byte-by-byte scanning across single-line,
/// multi-line, RS offsets, BOM/malformed BOM, NUL, and non-ASCII inputs.
#[test]
fn waiting_for_rs_fast_scan_matches_bytewise_9856() {
    let long_a = vec![b'a'; 200];
    let cases: [Vec<u8>; 14] = [
        vec![],
        b"\x1e1\n".to_vec(),
        b"abc\x1e1\n".to_vec(),
        b"\n\x1e1\n".to_vec(),
        b"a\nb\x1e1\n".to_vec(),
        b"\xef".to_vec(),
        b"\xef\xbb".to_vec(),
        long_a.clone(),
        b"abc\ndef\n".repeat(30),
        [b"xy\n".repeat(40), b"\x1e1\n".to_vec()].concat(),
        [vec![b'x'; 140], b"\x1e{\"ok\":true}\n".to_vec()].concat(),
        [b"\xef\xbb\xbf".as_slice(), &long_a].concat(),
        [b"\xef\x00".as_slice(), &long_a].concat(),
        [b"a\0\xff\x80\xc3(".repeat(30), b"\x1e42\n".to_vec()].concat(),
    ];
    for input in &cases {
        for cut in [input.len().max(1), 1, 2, 17, 64, 130] {
            let pieces: Vec<&[u8]> = if input.is_empty() {
                vec![&[]]
            } else {
                input.chunks(cut).collect()
            };
            let run = |off| {
                RUNS_OFF.with(|f| f.set(off));
                let res = (
                    transcript::<Values>(&pieces, true, |_| String::new()),
                    transcript::<Events>(&pieces, true, |_| String::new()),
                );
                RUNS_OFF.with(|f| f.set(false));
                res
            };
            assert_eq!(run(false), run(true), "len={} cut={cut}", input.len());
        }
    }
    for len in [0usize, 1, 15, 16, 17, 63, 64, 65, 128, 145] {
        let mut buf = vec![b'a'; len];
        assert_eq!(
            (
                find_byte(ASCII_RS, &buf),
                rfind_byte(b'\n', &buf),
                count_newlines(&buf)
            ),
            (None, None, 0)
        );
        for pos in (len > 0)
            .then(|| [0, len / 2, len - 1])
            .into_iter()
            .flatten()
        {
            buf[pos] = ASCII_RS;
            assert_eq!(find_byte(ASCII_RS, &buf), Some(pos));
            buf[pos] = b'\n';
            assert_eq!(
                (rfind_byte(b'\n', &buf), count_newlines(&buf)),
                (Some(pos), 1)
            );
            buf[pos] = b'a';
        }
    }
}
