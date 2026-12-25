use super::*;

/// #7750: [`JqOpenTail`] gives jq's parser's verdict on a value read a piece at a time: the fault,
/// the byte the value closes on, or still open, as one parser fed every byte from the first
/// answers, over random texts cut into random pieces, both of its readers included.
#[test]
fn open_tail_reads_pieces_as_jq_parser_reads_the_whole_7750() {
    fn reference(text: &[u8]) -> TailRead {
        let mut parser = Parser::new(1, 0, JQ_MAX_PARSING_DEPTH);
        parser.multi = true;
        for (at, &byte) in text.iter().enumerate() {
            if parser.feed(byte).is_err() {
                return TailRead::Fault;
            }
            if parser.emitted > 0 {
                return TailRead::Closed(at + 1);
            }
        }
        TailRead::Open
    }
    let atoms: [&[u8]; 34] = [
        b"[",
        b"]",
        b"{",
        b"}",
        b",",
        b":",
        b" ",
        b"\n",
        b"\t",
        b"\"",
        b"\\",
        b"a",
        b"1",
        b"-",
        b"0",
        b".",
        b"e",
        b"+",
        b"true",
        b"null",
        b"fals",
        b"nan",
        b"\\u",
        b"d83d",
        b"dc00",
        b"\x01",
        b"\xc3\xa9",
        b"\xff",
        b"\"k\"",
        b"\"v\"",
        b"12.5e3",
        b"[1,2]",
        b"{\"a\":1}",
        b"x",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for round in 0..60_000 {
        let mut text = vec![b"[{\""[round % 3]];
        if round % 3 == 1 && next(2) == 0 {
            text.extend_from_slice(b"\"k\":");
        }
        for _ in 0..next(14) {
            // Mostly well-formed: the plain reader's ground, with a stray atom now and then.
            let atom = if next(4) == 0 {
                atoms[next(atoms.len())]
            } else {
                [
                    &b"1,"[..],
                    b"\"s\",",
                    b"[2],",
                    b"{\"q\":3},",
                    b"true,",
                    b" ",
                ][next(6)]
            };
            text.extend_from_slice(atom);
        }
        let want = reference(&text);
        let mut reader = JqOpenTail::new();
        let mut from = 0;
        let mut got = TailRead::Open;
        while from < text.len() {
            let to = (from + 1 + next(6)).min(text.len());
            got = reader.read(&text[..to], from);
            if got != TailRead::Open {
                break;
            }
            from = to;
        }
        assert_eq!(got, want, "{:?}", String::from_utf8_lossy(&text));
    }
}

/// #7024: the prefix reader stops at the first fault, worded as the whole-stream reader words it,
/// and otherwise says whether it ends between top-level values.
#[test]
fn the_prefix_reader_words_the_fault_and_knows_a_boundary_7024() {
    let at = |text: &str| jq_stream_prefix_fault([text.as_bytes()], 1, 0);
    assert_eq!(at("{\"a\":1} [2]"), Ok(true));
    assert_eq!(at("{\"a\":1}\n"), Ok(true));
    assert_eq!(at("\"s\""), Ok(true));
    // A bare token waits for the byte that ends it, and an open container or string for the rest.
    assert_eq!(at("12"), Ok(false));
    assert_eq!(at("12 "), Ok(true));
    assert_eq!(at("[1,"), Ok(false));
    assert_eq!(at("\"ab"), Ok(false));
    // A fault is the whole-stream reader's, at the same place; the end of the text is not one.
    for text in ["[1 2]", "{\"a\" 1}\n", "1\n2]", "tru "] {
        assert_eq!(
            at(text).err(),
            jq_stream_fault([text.as_bytes()], 1, 0),
            "{text:?}"
        );
    }
    assert_eq!(at("{\"a\":"), Ok(false));
    assert!(jq_stream_fault([b"{\"a\":"], 1, 0).is_some());
    // The position it starts from is the one the message names from.
    assert_eq!(
        jq_stream_prefix_fault([b"]"], 7, 3),
        Err(String::from("Unmatched ']' at line 7, column 4"))
    );
}

/// #7024: a document the strict validator accepts (its depth capped at 127, since an object costs
/// jq's parser two slots and it refuses at 256) is one jq's parser reads without a fault. The
/// windowed reader of a pipe certifies the documents it drops by this, and words the stream's
/// first fault from the bytes as read only where the validator turns one down.
#[test]
fn what_the_strict_validator_accepts_jq_reads_7024() {
    use crate::json::validate::Validator;
    let seeds: &[&[u8]] = &[
        br#"{"a":[1,2.5e-3,-0,true,false,null],"b":{"c":"d\u00e9\ud83d\ude00\n\"\\\/"}}"#,
        br#"[[],{},"",0,1E+2,0.0]"#,
        br#""\ud800\udc00""#,
        b"123",
        b"-1.5",
        "\"\u{fffd}\u{e9}\"".as_bytes(),
    ];
    let alphabet: &[u8] =
        b"{}[]:,\"\\/ubnrtfe+-.0123456789adEtrulsx \t\r\n\x00\x01\x1f\x7f\xc3\xa9\xef\xbf\xbd\xff";
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let accepted = |doc: &[u8]| Validator::new(doc).with_max_depth(127).validate().is_ok();
    let check = |doc: &[u8]| {
        if accepted(doc) {
            let text = [doc, b"\n"].concat();
            assert_eq!(
                jq_stream_fault([text.as_slice()], 1, 0),
                None,
                "{:?}",
                String::from_utf8_lossy(doc)
            );
        }
    };
    let mut kept = 0;
    for round in 0..60_000 {
        let mut doc = seeds[round % seeds.len()].to_vec();
        for _ in 0..=(next() % 4) {
            let at = (next() as usize) % (doc.len() + 1);
            let byte = alphabet[(next() as usize) % alphabet.len()];
            match next() % 3 {
                0 => doc.insert(at, byte),
                1 if at < doc.len() => {
                    doc.remove(at);
                }
                _ if at < doc.len() => doc[at] = byte,
                _ => doc.push(byte),
            }
        }
        kept += usize::from(accepted(&doc));
        check(&doc);
    }
    // The mutations keep enough documents valid for the check to mean something.
    assert!(kept > 1_000, "{kept}");
    // Depth: 127 is the cap, at which 127 nested objects (254 slots) still parse.
    for depth in [126, 127, 128, 200] {
        let objects = format!("{}1{}", "{\"k\":".repeat(depth), "}".repeat(depth));
        let arrays = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        check(objects.as_bytes());
        check(arrays.as_bytes());
        assert_eq!(accepted(objects.as_bytes()), depth <= 127, "{depth}");
    }
}

/// #5804: a text that opens with part of the BOM and then departs from it is `Malformed BOM`
/// (every U+F000..=U+FFFF character starts `EF`, and U+FEC0 is `EF BB 80`); a whole BOM is
/// skipped and any other first byte is not a BOM. Rows captured from `/usr/bin/jq` 1.7.1.
#[test]
fn a_partial_bom_is_malformed_5804() {
    for text in ["\u{fffd}", "\u{fffd}e", "\u{f000}", "\u{ffff}1", "\u{fec0}"] {
        assert_eq!(message(text).as_deref(), Some("Malformed BOM"), "{text:?}");
    }
    // Not a BOM prefix: `EE 80 80`, a digit, and a whole BOM (skipped by the caller, so the
    // second one is an ordinary fault).
    for text in ["\u{e000}1", "1", "\u{feff}\u{feff}"] {
        assert_ne!(message(text).as_deref(), Some("Malformed BOM"), "{text:?}");
    }
    // A text that ends inside the prefix is the parser's.
    assert!(!malformed_bom(b"\xEF"));
    assert!(!malformed_bom(b"\xEF\xBB"));
    assert!(!malformed_bom(b""));
    assert!(!malformed_bom(b"\xEF\xBB\xBF1"));
    assert!(malformed_bom(b"\xEF\xBB1"));
}

fn message(text: &str) -> Option<String> {
    jq_parse_message(text.as_bytes())
}

/// #7966: a NUL outside a string is [`INVALID_CHARACTER`] at its own column, the token before
/// it checked first and a value it completes dropped. Rows captured from a driver over jq
/// master's `jv_parse.c` (commit fbee8f4, jqlang/jq#3606); jq 1.7.1 and 1.8.2 read the first
/// number rows as their number and the `true` row as `Invalid literal` at the end of input.
#[test]
fn a_nul_outside_a_string_is_an_invalid_character_7966() {
    for (text, want) in [
        ("\0", "Invalid character at line 1, column 1"),
        ("1\0", "Invalid character at line 1, column 2"),
        ("12\u{0}3", "Invalid character at line 1, column 3"),
        ("[1\0x,2]\n", "Invalid character at line 1, column 3"),
        ("[1,\0 2]", "Invalid character at line 1, column 4"),
        ("true\0", "Invalid character at line 1, column 5"),
        ("{\"a\":1\0}", "Invalid character at line 1, column 7"),
        ("{\"a\"\0:1}", "Invalid character at line 1, column 5"),
        ("[1,\n2\0]", "Invalid character at line 2, column 2"),
        ("1.5\0", "Invalid character at line 1, column 4"),
        ("nan\0", "Invalid character at line 1, column 4"),
        // The token before the NUL is checked first, in its own words.
        ("tr\0ue", "Invalid literal at line 1, column 3"),
        ("-\0", "Invalid numeric literal at line 1, column 2"),
        ("[[1]1\0]", "Expected separator between values at line 1, column 6"),
        // A second value before the NUL is still the fault `fromjson` names first.
        ("1 2\0", "Invalid character at line 1, column 4"),
        // Unchanged: a NUL in a string is a control character, met at the closing quote.
        (
            "\"a\0b\"",
            "Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 5",
        ),
    ] {
        assert_eq!(message(text).as_deref(), Some(want), "{text:?}");
    }
    // In a stream the values before the NUL are read, and the NUL is the fault.
    let fault = |text: &str| jq_stream_fault([text.as_bytes()], 1, 0);
    assert_eq!(
        fault("1 \0 2").as_deref(),
        Some("Invalid character at line 1, column 3")
    );
    assert_eq!(
        fault("1\n  \0").as_deref(),
        Some("Invalid character at line 2, column 3")
    );
    assert_eq!(jq_stream_fault_offset(b"[] \0"), Some(3));
}

/// #5555: a stream of values is clean until a fault, which is worded and placed as jq's
/// `main` places it across files read as one stream. Rows captured from `/usr/bin/jq` 1.7.1.
#[test]
fn names_the_first_fault_of_a_stream_5555() {
    let fault = |chunks: &[&str], line, column| {
        jq_stream_fault(chunks.iter().map(|c| c.as_bytes()), line, column)
    };
    assert_eq!(fault(&[], 1, 0), None);
    assert_eq!(fault(&[" \n"], 1, 0), None);
    assert_eq!(fault(&["1 2 [3] {\"a\":4}\n"], 1, 0), None);
    assert_eq!(
        fault(&["1 [2,"], 1, 0).as_deref(),
        Some("Unfinished JSON term at EOF at line 1, column 5")
    );
    // Files are one stream: lines run on, and a value can span the seam.
    assert_eq!(
        fault(&["1\n2\n", "3\n{\"a\":1,}\n"], 1, 0).as_deref(),
        Some("Expected another key-value pair at line 4, column 8")
    );
    assert_eq!(fault(&["[1,", "2]"], 1, 0), None);
    // A text that starts part-way in is placed by the position it is given.
    assert_eq!(
        fault(&["}"], 3, 4).as_deref(),
        Some("Unmatched '}' at line 3, column 5")
    );
    // The newline after a bare token is read: the fault is on the next line.
    assert_eq!(
        fault(&["ul\n"], 1, 0).as_deref(),
        Some("Invalid numeric literal at line 2, column 0")
    );
}

/// Every row was captured live from `/usr/bin/jq` 1.7.1: `"<text>" | try fromjson catch .`,
/// less the `(while parsing '<text>')` it appends.
#[test]
fn names_the_fault_jq_names_5309() {
    for (text, want) in [
        ("a,b", "Invalid numeric literal at line 1, column 2"),
        ("a b", "Invalid numeric literal at line 1, column 2"),
        ("a", "Invalid numeric literal at EOF at line 1, column 1"),
        ("nul", "Invalid literal at EOF at line 1, column 3"),
        ("truee", "Invalid literal at EOF at line 1, column 5"),
        ("1 2", "Unexpected extra JSON values"),
        ("true false", "Unexpected extra JSON values"),
        ("[1,", "Unfinished JSON term at EOF at line 1, column 3"),
        ("{", "Unfinished JSON term at EOF at line 1, column 1"),
        ("[1,]", "Expected another array element at line 1, column 4"),
        (
            "{\"a\":1,}",
            "Expected another key-value pair at line 1, column 8",
        ),
        (
            "{\"a\" 1}",
            "Expected separator between values at line 1, column 7",
        ),
        (
            "[1 2]",
            "Expected separator between values at line 1, column 5",
        ),
        ("{\"a\":}", "Unmatched '}' at line 1, column 6"),
        ("}", "Unmatched '}' at line 1, column 1"),
        ("{]", "Unmatched ']' at line 1, column 2"),
        (
            "[1}",
            "Objects must consist of key:value pairs at line 1, column 3",
        ),
        ("1,2", "Expected value before ',' at line 1, column 2"),
        ("1:2", "Expected string key before ':' at line 1, column 2"),
        ("\"abc", "Unfinished string at EOF at line 1, column 4"),
        ("\"a\\x\"", "Invalid escape at line 1, column 5"),
        ("a\n,b", "Invalid numeric literal at line 2, column 0"),
        (
            "\u{feff}\u{feff}1",
            "Invalid numeric literal at EOF at line 1, column 4",
        ),
        ("", "Expected JSON value"),
        (" ", "Expected JSON value"),
    ] {
        assert_eq!(message(text).as_deref(), Some(want), "{text:?}");
    }
}

#[test]
fn reads_a_single_value_as_valid() {
    for text in [
        "1",
        " [1, {\"a\": \"b\"}] ",
        "null",
        "-Infinity",
        "nan",
        "\u{feff}[1]",
        "{}",
        ".5",
        "1.e5",
        "\"\\ud83d\\ude00\"",
    ] {
        assert_eq!(message(text), None, "{text:?}");
    }
}

/// The faults a container reports for a misplaced token, and the value that survives a
/// following token (every row captured live from jq 1.7.1).
#[test]
fn misplaced_tokens_5309() {
    for (text, want) in [
        (
            "[1[",
            "Expected separator between values at line 1, column 3",
        ),
        ("[1:", "':' not as part of an object at line 1, column 3"),
        ("{1:", "Object keys must be strings at line 1, column 3"),
        (
            "{\"a\",",
            "Objects must consist of key:value pairs at line 1, column 5",
        ),
        // The second top-level value is complete when the `[` arrives, and that is the fault.
        ("1 2[", "Unexpected extra JSON values"),
        ("1e", "Invalid numeric literal at EOF at line 1, column 2"),
        ("1e+", "Invalid numeric literal at EOF at line 1, column 3"),
        (".", "Invalid numeric literal at EOF at line 1, column 1"),
        // Valid escapes, and a surrogate pair, inside a text that fails later.
        (
            "\"a\\n\\/\\u00e9\\ud83d\\ude00\" 1",
            "Unexpected extra JSON values",
        ),
    ] {
        assert_eq!(message(text).as_deref(), Some(want), "{text:?}");
    }
    assert_eq!(message("1e+5"), None);
    assert_eq!(message("-1E-5"), None);
}

#[test]
fn string_escapes_and_depth() {
    assert_eq!(
        message("\"\\ud800\"").as_deref(),
        Some("Invalid \\uXXXX\\uXXXX surrogate pair escape at line 1, column 8")
    );
    assert_eq!(
        message("\"\\u12\"").as_deref(),
        Some("Invalid \\uXXXX escape at line 1, column 6")
    );
    assert_eq!(
        message("\"\\u12zz\"").as_deref(),
        Some("Invalid characters in \\uXXXX escape at line 1, column 8")
    );
    assert_eq!(
        message("\"a\u{1}\"").as_deref(),
        Some(
            "Invalid string: control characters from U+0000 through U+001F must be escaped \
                 at line 1, column 4"
        )
    );
    let deep = "[".repeat(257);
    assert_eq!(
        message(&deep).as_deref(),
        Some("Exceeds depth limit for parsing at line 1, column 257")
    );
    assert_eq!(
        message(&"[".repeat(256)).as_deref(),
        Some("Unfinished JSON term at EOF at line 1, column 256")
    );
}

/// #7758: the first escape jq's parser refuses, at its backslash, by the rules the parser itself
/// applies to a string ([`check_escape`]): every shape the hunt captured from jq 1.7.1 and 1.8.2.
#[test]
fn refused_escape_offset_is_where_the_parser_refuses_an_escape_7758() {
    for (text, want) in [
        (r#""\ud83d""#, Some(1)),
        (r#""\uD83D""#, Some(1)),
        (r#""\udc00""#, None),
        (r#""\udc00\udc01""#, None),
        (r#""\ud83d\ude00""#, None),
        (r#""\uD83D\uDE00""#, None),
        (r#""\ud83dx""#, Some(1)),
        (r#""\uD83D\u0041""#, Some(1)),
        (r#""\ud83d\n""#, Some(1)),
        (r#""\udc00\ud83d""#, Some(7)),
        (r#""\ud83d\ud83d\ude00""#, Some(1)),
        (r#""ab\ud83d""#, Some(3)),
        (r#"{"\ud800":1}"#, Some(2)),
        (r#"[{"a":["\ud83d"]}]"#, Some(8)),
        (r#"1 "ok" ["\x"]"#, Some(9)),
        (r#"{"\u12":1}"#, Some(2)),
        (r#""\u12zz""#, Some(1)),
        // An escaped backslash is no start of an escape; one at the very end is left alone.
        (r#""\\ud83d" "\\x""#, None),
        (r#""a\"b\/\b\f\n\r\t""#, None),
        ("\"\\", None),
        ("[1, 2, \"no escapes\"]", None),
    ] {
        assert_eq!(jq_refused_escape_offset(text.as_bytes()), want, "{text}");
        // The parser refuses the same texts, at the string the escape is in.
        if want.is_some() {
            let fault = jq_stream_fault_offset(text.as_bytes());
            assert!(
                fault.is_some_and(|at| at >= want.unwrap()),
                "{text}: {fault:?}"
            );
        } else if !text.ends_with('\\') {
            assert_eq!(jq_stream_fault([text], 1, 0), None, "{text}");
        }
    }
}

/// #7758: the escape search with its fast paths and word-at-a-time scan answers as the plain
/// walk it replaced (every backslash through [`check_escape`]) on texts dense with backslashes,
/// escaped backslashes before a `u`, surrogate halves in both cases at every position, and
/// escapes cut short at the end of the text.
#[test]
fn refused_escape_offset_agrees_with_the_walk_it_replaced_7758() {
    fn walk(text: &[u8]) -> Option<usize> {
        let mut from = 0;
        while let Some(found) = text[from..].iter().position(|&byte| byte == b'\\') {
            let backslash = from + found;
            if backslash + 1 == text.len() {
                return None;
            }
            match check_escape(text, backslash + 1) {
                Ok(end) => from = end,
                Err(_) => return Some(backslash),
            }
        }
        None
    }
    const PIECES: &[&[u8]] = &[
        b"\\",
        b"\\\\",
        b"\\u",
        b"\\ud83d",
        b"\\uD83D",
        b"\\ude00",
        b"\\uDE00",
        b"\\udbff",
        b"\\udc00",
        b"\\u0041",
        b"\\u00e9",
        b"\\ud8",
        b"\\uzz12",
        b"\\n",
        b"\\\"",
        b"\\/",
        b"\\x",
        b"u",
        b"d83d",
        b"\"",
        b"a",
        "\u{e9}".as_bytes(),
        b" ",
        b"0",
    ];
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = |bound: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % bound
    };
    let mut text = Vec::new();
    for _ in 0..200_000 {
        text.clear();
        for _ in 0..next(24) {
            text.extend_from_slice(PIECES[next(PIECES.len())]);
        }
        // Every cut of the text, so an escape is cut short at the end of the text and the
        // word-at-a-time scan meets its last backslash at every offset in a word.
        let cut = next(text.len() + 1);
        assert_eq!(
            jq_refused_escape_offset(&text[..cut]),
            walk(&text[..cut]),
            "{:?}",
            String::from_utf8_lossy(&text[..cut])
        );
    }
}

fn depth_fault(text: &str, line: usize, column: usize) -> Option<String> {
    let index = crate::json::JsonIndex::build(text.as_bytes());
    jq_input_depth_fault(text.as_bytes(), index.bp(), InputSource::Stream, || {
        (line, column)
    })
}

fn nest(open: &str, inner: &str, close: &str, levels: usize) -> String {
    format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
}

/// Every boundary captured live from `/usr/bin/jq` 1.7.1 (`jq -c length`): an object holds two
/// stack entries once its key is read, but the key itself is never refused (#5497).
#[test]
fn input_depth_fault_refuses_what_jq_refuses_5497() {
    for (text, want) in [
        (nest("[", "", "]", 256), None),
        (nest("[", "1", "]", 256), None),
        (
            nest("[", "", "]", 257),
            Some("Exceeds depth limit for parsing at line 1, column 257"),
        ),
        (nest("{\"a\":", "1", "}", 128), None),
        (
            nest("{\"a\":", "1", "}", 129),
            Some("Exceeds depth limit for parsing at line 1, column 641"),
        ),
        // The BP's excess peaks at exactly 129 here (the 128th key and the empty object),
        // so this is the shape that pins the pre-filter's bound.
        (
            nest("{\"a\":", "{}", "}", 128),
            Some("Exceeds depth limit for parsing at line 1, column 641"),
        ),
        (nest("[{\"a\":", "1", "}]", 85), None),
        (
            nest("[{\"a\":", "1", "}]", 86),
            Some("Exceeds depth limit for parsing at line 1, column 512"),
        ),
        (nest("[", "{\"a\":1}", "]", 255), None),
        (nest("[", "{}", "]", 255), None),
        (
            nest("[", "{\"a\":[1]}", "]", 254),
            Some("Exceeds depth limit for parsing at line 1, column 260"),
        ),
    ] {
        assert_eq!(depth_fault(&text, 1, 0).as_deref(), want, "{text}");
    }
}

/// The position continues from where the document sits in its input, as jq counts it: a
/// newline inside the document moves the line, and the column restarts there.
#[test]
fn input_depth_fault_names_the_position_in_the_input_5497() {
    let deep = nest("[", "", "]", 300);
    assert_eq!(
        depth_fault(&deep, 4, 0).as_deref(),
        Some("Exceeds depth limit for parsing at line 4, column 257")
    );
    assert_eq!(
        depth_fault(&deep, 2, 10).as_deref(),
        Some("Exceeds depth limit for parsing at line 2, column 267")
    );
    let broken = format!("[\n{}", &deep[1..]);
    assert_eq!(
        depth_fault(&broken, 3, 5).as_deref(),
        Some("Exceeds depth limit for parsing at line 4, column 256")
    );
}

/// A document jq refuses for something else first is not a depth refusal, and a bracket
/// inside a string is not a container.
#[test]
fn input_depth_fault_reports_only_the_depth_limit_5497() {
    let syntax_first = format!("[1,,{}]", nest("[", "", "]", 300));
    assert_eq!(depth_fault(&syntax_first, 1, 0), None);
    let strings = nest("[", "\"[[[[{{{{\"", "]", 200);
    assert_eq!(depth_fault(&strings, 1, 0), None);
}

/// Under `--slurp` the synthesized array is not one of jq's levels: its members get the
/// whole limit, and the message has no position to name.
#[test]
fn input_depth_fault_does_not_count_the_slurp_wrapper_5497() {
    let slurped = |members: &[String]| {
        let text = format!("[{}]", members.join(","));
        let index = crate::json::JsonIndex::build(text.as_bytes());
        // A position the message would show if it were used.
        jq_input_depth_fault(text.as_bytes(), index.bp(), InputSource::Slurped, || (9, 9))
    };
    assert_eq!(slurped(&[nest("[", "1", "]", 256), "2".into()]), None);
    assert_eq!(slurped(&[nest("{\"a\":", "1", "}", 128)]), None);
    assert_eq!(
        slurped(&["1".into(), nest("[", "", "]", 257)]).as_deref(),
        Some("Exceeds depth limit for parsing")
    );
    assert_eq!(
        slurped(&[nest("{\"a\":", "1", "}", 129)]).as_deref(),
        Some("Exceeds depth limit for parsing")
    );
}

/// The library's verdict is computed once per index (#8330): every later call, through any
/// entry and from any node of the document, reads the one the index holds.
#[test]
fn document_depth_fault_is_computed_once_per_index_8330() {
    use crate::jq::eval_generic::{eval_each_with_cursor_using, eval_with_cursor_using};
    use crate::jq::{eval, eval_full, parse, JqSemantics, QueryResult};
    let scans = || DOCUMENT_DEPTH_SCANS.with(core::cell::Cell::get);
    for (text, refused) in [
        (nest("[", "1", "]", 300), true),
        (nest("[", "1", "]", 256), false),
    ] {
        let index = crate::json::JsonIndex::build(text.as_bytes());
        let root = index.root(text.as_bytes());
        let inner = root.first_child().expect("an array");
        let before = scans();
        for program in [".", "length", "[..] | length", ".[0]"] {
            let expr = parse(program).unwrap();
            for cursor in [root, inner] {
                let answers = [
                    matches!(
                        eval::<Vec<u64>, JqSemantics>(&expr, cursor),
                        QueryResult::Error(_)
                    ),
                    matches!(
                        eval_full::<Vec<u64>, JqSemantics>(&expr, cursor),
                        QueryResult::Error(_)
                    ),
                    eval_with_cursor_using::<JqSemantics, _>(&expr, cursor).is_error(),
                    eval_each_with_cursor_using::<JqSemantics, _>(&expr, cursor, &mut |_| true)
                        .is_some(),
                ];
                assert_eq!(answers, [refused; 4], "{program}, refused {refused}");
            }
        }
        assert_eq!(scans() - before, 1, "refused {refused}");
    }
}

/// A document the reindex bridge wrote out from a value is not a text jq parsed, so a value a
/// program built past jq's parse limit is not refused when it is evaluated as a document
/// (#8330), and no verdict is computed for it.
#[test]
fn reindexed_document_is_not_refused_8330() {
    use crate::jq::{eval, parse, JqSemantics, OwnedValue, QueryResult};
    let mut value = OwnedValue::Int(1);
    for _ in 0..300 {
        value = OwnedValue::Array(vec![value].into());
    }
    let doc = value.reindexed::<JqSemantics>().expect("reindexes");
    let before = DOCUMENT_DEPTH_SCANS.with(core::cell::Cell::get);
    let expr = parse("[paths] | length").unwrap();
    match eval::<Vec<u64>, JqSemantics>(&expr, doc.root()) {
        QueryResult::Owned(OwnedValue::Int(300)) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(DOCUMENT_DEPTH_SCANS.with(core::cell::Cell::get), before);
}

#[test]
fn depth_fault_offset_is_the_refused_bracket_5497() {
    let deep = nest("[", "", "]", 300);
    assert_eq!(jq_depth_fault_offset(deep.as_bytes()), Some(256));
    // jq reads on into the next value, and meets the limit there.
    let after = format!("1 {deep} 2");
    assert_eq!(jq_depth_fault_offset(after.as_bytes()), Some(2 + 256));
    let syntax_first = format!("[1,,{deep}]");
    assert_eq!(jq_depth_fault_offset(syntax_first.as_bytes()), None);
    let objects = format!("\u{feff}{}", nest("{\"a\":", "1", "}", 129));
    assert_eq!(jq_depth_fault_offset(objects.as_bytes()), Some(3 + 640));
    assert_eq!(jq_depth_fault_offset(b"[1,,2]"), None);
}

/// The stream form reads every top-level value, places a depth refusal where the single-text
/// form does, and stops there: what follows the refused bracket is never read (#7470). A
/// fault of any other kind is placed on the byte the parser meets it at (#7611).
#[test]
fn stream_fault_offset_is_the_first_fault_of_the_stream_7470() {
    let deep = nest("[", "", "]", 300);
    assert_eq!(jq_stream_fault_offset(deep.as_bytes()), Some(256));
    let after = format!("1 2 {{\"a\":3}} {deep} 4");
    assert_eq!(jq_stream_fault_offset(after.as_bytes()), Some(12 + 256));
    // A fault of another kind first is that fault's byte.
    let syntax_first = format!("1 ] {deep}");
    assert_eq!(jq_stream_fault_offset(syntax_first.as_bytes()), Some(2));
    assert_eq!(jq_stream_fault_offset(b"[1,,2]"), Some(3));
    // A bad token at the delimiter that ends it, a bad string at its closing quote.
    assert_eq!(jq_stream_fault_offset(b"[x[x[x"), Some(2));
    assert_eq!(jq_stream_fault_offset(b"1 truex 2"), Some(7));
    assert_eq!(jq_stream_fault_offset(b"[\"a\x01b\"]"), Some(5));
    // None before the end: a clean stream, or one only the end leaves unfinished.
    assert_eq!(jq_stream_fault_offset(b"1 2 [3]"), None);
    assert_eq!(jq_stream_fault_offset(b"1 [2"), None);
    // What follows the refused bracket is never read, malformed or not.
    let open = format!("{}\u{1}]]", "{\"a\":".repeat(129));
    assert_eq!(jq_stream_fault_offset(open.as_bytes()), Some(128 * 5));
    // It agrees with the message `jq_stream_fault_end` gives for the same text.
    for text in [deep.as_str(), after.as_str(), open.as_str()] {
        let (message, _) = jq_stream_fault_end([text], 1, 0).unwrap();
        assert!(is_jq_depth_fault(&message), "{message}");
    }
}

/// The bracket walk refuses exactly where the parser does: on every boundary shape above and
/// on random mixed nestings, with brackets inside strings and escaped quotes (#5497).
#[test]
fn stack_reaches_agrees_with_the_parser_5497() {
    let parser_refuses = |text: &str| {
        jq_parse_fault(text.as_bytes(), 1, 0, JQ_MAX_PARSING_DEPTH).is_some_and(|f| f.depth)
    };
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..400 {
        let depth = 100 + (next() % 200) as usize;
        let (mut open, mut close) = (String::new(), Vec::new());
        for _ in 0..depth {
            if next() % 2 == 0 {
                open.push_str(["[", "[1,\"]\",", "[\"[{\\\"\","][(next() % 3) as usize]);
                close.push("]");
            } else {
                open.push_str(["{\"a\":", "{\"k\":{},\"a\":"][(next() % 2) as usize]);
                close.push("}");
            }
        }
        close.reverse();
        let text = format!("{open}1{}", close.concat());
        let head = &text[..text.len().min(120)];
        assert_eq!(
            stack_reaches(text.as_bytes(), JQ_MAX_PARSING_DEPTH),
            parser_refuses(&text),
            "{head}"
        );
    }
    assert!(!stack_reaches(b"[\"unterminated", JQ_MAX_PARSING_DEPTH));
}

/// #6485: the chunk a fault is read in, and whether it is the end of the text. A value that
/// spans two chunks is one value, and a fault in the second is the second's.
#[test]
fn a_fault_is_placed_in_the_chunk_the_parser_was_reading_6485() {
    let place = |chunks: &[&str]| jq_stream_fault_chunk(chunks.iter().map(|c| c.as_bytes()));
    assert_eq!(place(&[]), None);
    assert_eq!(place(&["1\n", "2\n"]), None);
    assert_eq!(place(&["[1,}", "2"]), Some((0, false)));
    assert_eq!(place(&["1", "[1,}", "2"]), Some((1, false)));
    // Text that ends inside a value is the last chunk's, whichever chunk opened it.
    assert_eq!(place(&["[1,", "2"]), Some((1, true)));
    assert_eq!(place(&["1 [", ""]), Some((1, true)));
    // A value that spans the chunks: the fault is where the bytes are.
    assert_eq!(place(&["[1,", "}"]), Some((1, false)));
    // The parse-depth limit is a fault like any other.
    let deep = "[".repeat(JQ_MAX_PARSING_DEPTH + 1);
    assert_eq!(place(&["1", &deep]), Some((1, false)));
}
