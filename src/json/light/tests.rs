use super::*;

/// Keys that follow one another with one note share an entry, and each key still reads its
/// own note, whatever the order they are asked for (#6547).
#[test]
fn test_bridged_key_notes_are_found_in_any_order_6547() {
    use crate::jq::KeyNote;
    let (plain, str) = (Some(KeyNote::Plain), Some(KeyNote::Str));
    // `None` for a key means a mapping without notes: its keys are not pushed.
    let keys: [(&str, Option<Option<KeyNote>>, usize); 20] = [
        ("a", Some(None), 0),
        ("1", Some(plain.clone()), 1),
        ("b", Some(None), 1),
        ("2", Some(plain.clone()), 1),
        ("~", Some(plain.clone()), 1),
        ("3", Some(str.clone()), 2),
        ("4", Some(str.clone()), 2),
        ("5", Some(None), 2),
        ("6", Some(str.clone()), 3),
        ("7", None, 3),
        ("8", Some(str), 4),
        ("<<", Some(Some(KeyNote::Merge)), 5),
        ("9", Some(plain.clone()), 6),
        ("c", Some(Some(KeyNote::Alias)), 7),
        ("d", Some(Some(KeyNote::Alias)), 8),
        ("10", Some(plain.clone()), 9),
        // Noted though its text says it all, so it is alone.
        ("e", Some(plain.clone()), 10),
        ("11", Some(plain.clone()), 11),
        ("f", Some(None), 11),
        ("12", Some(plain), 11),
    ];
    let mut notes = BridgedKeyNotes::default();
    for (at, (key, note, runs)) in keys.iter().enumerate() {
        match note {
            Some(note) => notes.push(at * 10, key, note.as_ref()),
            None => notes.interrupt(),
        }
        assert_eq!(notes.runs.len(), *runs, "{key}");
    }
    let check = |at: usize| {
        let (key, note, _) = &keys[at];
        let want = note.as_ref().and_then(Option::as_ref);
        assert_eq!(notes.at(at * 10, key), want, "{key}");
    };
    for first in 0..keys.len() {
        for then in (0..keys.len()).chain((0..keys.len()).rev()) {
            check(first);
            check(then);
        }
    }
}

// ------------------------------------------------------------------
// #5650: the byte a sibling ends on, and JSON whitespace only.
// ------------------------------------------------------------------

/// `preceding_gap_ok(text, at, Some(b','))` for the `2` of `"<head>,2"`.
fn comma_gap_ok(head: &[u8]) -> bool {
    // STYLE-0013: a unit test of the shared check itself; there is no field to route through.
    let mut text = head.to_vec();
    text.extend_from_slice(b",2");
    preceding_gap_ok(&text, head.len() + 1, Some(b','))
}

#[test]
fn test_a_sibling_must_end_on_a_byte_a_value_can_end_on_5650() {
    for ok in [
        &b"[1"[..],
        b"[1.",
        b"[.5",
        b"[-0",
        b"[1e5",
        b"[1.5E+3",
        b"[\"a\"",
        b"[[1]",
        b"[{}",
        b"[true",
        b"[false",
        b"[null",
        b"[nan",
        b"[-nan",
        b"[Nan0",
        b"[Infinity",
        b"[-Infinity",
        b"[1 ",
        b"[1\n\t\r ",
    ] {
        assert!(comma_gap_ok(ok), "{:?}", String::from_utf8_lossy(ok));
    }
    for bad in [
        &b"[1@"[..],
        b"[\"a\"@",
        b"[true@",
        b"[[1]@",
        b"[1\x0c",
        b"[\"a\"\x0c",
        b"[1\x00",
        b"[1null",
        b"[1true",
        b"[1false",
        b"[1e",
        b"[-1x",
        b"[.5x",
        b"[1e+",
        b"[1-",
    ] {
        assert!(!comma_gap_ok(bad), "{:?}", String::from_utf8_lossy(bad));
    }
}

#[test]
fn test_a_digit_ending_glued_token_is_left_to_the_decode_5650() {
    // The trade `sibling_end_ok` documents: one byte test per number, so `0x1` is not seen here.
    assert!(comma_gap_ok(b"[0x1"));
    assert!(comma_gap_ok(b"[1_000"));
}

#[test]
fn test_a_form_feed_is_not_whitespace_in_a_trailing_gap_5650() {
    assert!(trailing_gap_ok(b"[1 \n\t\r]", 2, b']'));
    assert!(!trailing_gap_ok(b"[1\x0c]", 2, b']'));
    assert!(!trailing_gap_ok(b"[1@]", 2, b']'));
}

/// #5654: the end of a container's last child, which the trailing-gap check starts from, for
/// each kind of child.
#[test]
fn test_last_child_text_end_covers_scalars_containers_and_empties_5654() {
    use crate::json::JsonIndex;
    let text = br#"[1, "ab", [2, [3]], {"k": []}, {}, []]"#;
    let index = JsonIndex::build(text);
    let root = index.root(text);
    let StandardJson::Array(elements) = root.value() else {
        panic!("an array");
    };
    let ends: Vec<Option<usize>> = elements
        .cursor_iter()
        .map(|c| c.text_position().and_then(|s| c.last_child_text_end(s)))
        .collect();
    let end_of = |needle: &[u8]| {
        let at = text
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("present");
        Some(at + needle.len())
    };
    assert_eq!(
        ends,
        [
            Some(2),
            end_of(b"\"ab\""),
            end_of(b"[2, [3]]"),
            end_of(b"{\"k\": []}"),
            end_of(b"{}"),
            Some(text.len() - 1),
        ]
    );
}

/// #5683: `plain_int_at` reads the integers the general decode reads as the same number, and
/// declines every spelling that is not one.
#[test]
fn test_plain_int_at_reads_only_plain_integers_5683() {
    use crate::jq::document::DocumentCursor;
    use crate::json::JsonIndex;
    let read = |text: &str| -> Option<i64> {
        let doc = alloc::format!("[{text}]");
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let first = root.first_child()?;
        let at = first.text_position()?;
        DocumentCursor::plain_int_at(&first, at)
    };
    for (text, want) in [
        ("0", Some(0)),
        ("7", Some(7)),
        ("-7", Some(-7)),
        ("123456789012345678", Some(123_456_789_012_345_678)),
        ("-123456789012345678", Some(-123_456_789_012_345_678)),
        (" 42 ", Some(42)),
        // declined: left to the general decode
        ("-0", None),
        ("00", None),
        ("007", None),
        ("-07", None),
        ("1234567890123456789", None),
        ("1.0", None),
        ("1.5", None),
        ("1e3", None),
        ("1E3", None),
        ("12x", None),
        ("+1", None),
        ("-", None),
        ("\"1\"", None),
        ("true", None),
    ] {
        assert_eq!(read(text), want, "{text:?}");
    }
    // The last element ends at `]`, a comma-less token end.
    let doc = b"[1,22]";
    let index = JsonIndex::build(doc);
    let last = index
        .root(doc)
        .first_child()
        .unwrap()
        .next_sibling()
        .unwrap();
    let at = last.text_position().unwrap();
    assert_eq!(DocumentCursor::plain_int_at(&last, at), Some(22));
}

/// #5683: wherever `plain_int_at` answers, the general decode of the same token is that
/// integer, spelled the same.
#[test]
fn test_plain_int_at_agrees_with_the_general_decode_5683() {
    use crate::jq::document::DocumentCursor;
    use crate::jq::JqSemantics;
    use crate::jq::OwnedValue;
    use crate::json::JsonIndex;
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let digits = b"0123456789";
    let mut answered = 0;
    for _ in 0..5_000 {
        let mut token = String::new();
        if next() % 3 == 0 {
            token.push('-');
        }
        for _ in 0..(next() % 21) {
            token.push(digits[(next() % 10) as usize] as char);
        }
        match next() % 8 {
            0 => token.push_str(".5"),
            1 => token.push_str("e2"),
            2 => token.push('x'),
            _ => {}
        }
        if token.trim_start_matches('-').is_empty() {
            continue;
        }
        let doc = alloc::format!("[{token},0]");
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let Some(first) = root.first_child() else {
            continue;
        };
        let Some(at) = first.text_position() else {
            continue;
        };
        if let Some(value) = DocumentCursor::plain_int_at(&first, at) {
            answered += 1;
            let general = OwnedValue::from_number_literal::<JqSemantics>(&token);
            assert_eq!(general.to_json(), value.to_string(), "{token:?}");
        }
    }
    assert!(
        answered > 500,
        "the sweep must reach the reader: {answered}"
    );
}

/// Every container's cursor in `text`, in document order.
fn container_cursors<'a>(index: &'a JsonIndex, text: &'a [u8]) -> Vec<JsonCursor<'a>> {
    let mut out = Vec::new();
    let mut stack = vec![index.root(text)];
    while let Some(c) = stack.pop() {
        if text
            .get(c.text_position().unwrap_or(usize::MAX))
            .is_some_and(|b| matches!(b, b'[' | b'{'))
        {
            out.push(c);
        }
        let mut kids = Vec::new();
        let mut child = c.first_child();
        while let Some(k) = child {
            kids.push(k);
            child = k.next_sibling();
        }
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// #5869: `container_end_bp` answers the same from the closer-run memo as from a scan, in
/// whatever order the containers are asked. A fresh index has no memo, so its answer is the
/// scan's; the memoed index is asked in document order, in reverse, and interleaved from both
/// ends, over spines, combs, empty and scalar leaves, junk between closers and a `]` inside
/// a string.
#[test]
fn test_container_end_bp_memo_agrees_with_the_scan_in_any_order_5869() {
    let nest = |n: usize, leaf: &str| format!("{}{leaf}{}", "[".repeat(n), "]".repeat(n));
    let docs = [
        nest(40, "1"),
        nest(40, "[]"),
        nest(40, "{}"),
        nest(150, r#""a]b""#),
        // Closers separated by whitespace and by junk the scan skips.
        "[ [ [ 1 ] ] , [ [ 2 ] @ ] ]".to_string(),
        "[[1@]]".to_string(),
        // A comb: each level has a sibling spine of its own.
        format!(
            "[{}]",
            (0..30)
                .map(|i| nest(i % 7 + 1, "true"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        format!(
            r#"{{"a":{},"b":{},"c":[{},{}]}}"#,
            nest(70, "1"),
            nest(3, "[]"),
            nest(5, "null"),
            nest(80, "{}")
        ),
        // Spines under objects, which end in `}`.
        format!("{}1{}", r#"{"k":"#.repeat(90), "}".repeat(90)),
        "[[],[[]],[[],[]]]".to_string(),
    ];
    for doc in &docs {
        let text = doc.as_bytes();
        let n = container_cursors(&JsonIndex::build(text), text).len();
        let expected: Vec<Option<usize>> = (0..n)
            .map(|i| {
                let fresh = JsonIndex::build(text);
                container_cursors(&fresh, text)[i].container_end_bp()
            })
            .collect();
        let orders: [Vec<usize>; 4] = [
            (0..n).collect(),
            (0..n).rev().collect(),
            (0..n).flat_map(|i| [i, n - 1 - i]).collect(),
            (0..n).map(|i| (i * 7 + 3) % n).collect(),
        ];
        for order in orders {
            let index = JsonIndex::build(text);
            let cursors = container_cursors(&index, text);
            for i in order {
                assert_eq!(cursors[i].container_end_bp(), expected[i], "{doc} @ {i}");
                // Asked twice in a row: the second is answered from the memo it just wrote.
                assert_eq!(
                    cursors[i].container_end_bp(),
                    expected[i],
                    "{doc} @ {i} again"
                );
            }
        }
    }
}

/// #5869: a walk down a linear nest scans its closers once, not once per level. The count is
/// of scans, not time, so it fails if the per-level rescan returns, at a depth a debug build
/// walks in milliseconds.
#[test]
fn test_container_end_bp_scans_a_spine_once_5869() {
    const DEPTH: usize = 20_000;
    for leaf in ["1", "[]", r#""x]""#] {
        let doc = format!("{}{leaf}{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
        let text = doc.as_bytes();
        let index = JsonIndex::build(text);
        let cursors = container_cursors(&index, text);
        CLOSE_RUN_SCANS.with(|n| n.set(0));
        for c in &cursors {
            assert!(c.container_end_bp().is_some());
        }
        let scans = CLOSE_RUN_SCANS.with(Cell::get);
        assert!(
            scans <= 2,
            "{leaf}: {scans} scans for {} containers",
            cursors.len()
        );
    }
}

/// #5869: the memo holds a bounded number of runs, keeping the newest.
#[test]
fn test_close_runs_are_bounded_and_keep_the_newest_5869() {
    let index = JsonIndex::build(b"[]");
    for leaf in 0..CLOSE_RUN_CAPACITY * 3 {
        index.record_close_run(CloseRun {
            leaf,
            first: leaf + 1,
            hi: leaf + 1,
            at: leaf + 1,
            end: 0,
        });
        let runs = index.close_runs.borrow();
        assert!(runs.len() <= CLOSE_RUN_CAPACITY);
        assert_eq!(runs.last().map(|r| r.leaf), Some(leaf));
    }
    assert_eq!(index.close_runs.borrow().len(), CLOSE_RUN_CAPACITY);
}

/// #5654: `last_open_before` finds the last 1 bit below `end`, across word boundaries, at a
/// full-word mask, and after a run of more than a word of zeros (a run of closers).
#[test]
fn test_last_open_before_crosses_words_and_masks_5654() {
    // Bit `p` is `words[p / 64] >> (p % 64)`.
    let words = [0b1u64, 0, 0, 1u64 << 63, 0b10];
    assert_eq!(last_open_before(&words, 0), None);
    assert_eq!(last_open_before(&words, 1), Some(0));
    // Strictly before `end`: bit 0 is not before 0, but is before 1 and every later end.
    assert_eq!(last_open_before(&words, 2), Some(0));
    // A run of 191 zeros (words 1 and 2 and the low part of 0) back to bit 0.
    assert_eq!(last_open_before(&words, 3 * 64), Some(0));
    // The top bit of word 3 is position 255; an end at 256 keeps the whole word (`keep == 64`).
    assert_eq!(last_open_before(&words, 256), Some(255));
    assert_eq!(last_open_before(&words, 255), Some(0));
    // Bit 1 of word 4 is position 257.
    assert_eq!(last_open_before(&words, 258), Some(257));
    assert_eq!(last_open_before(&words, 257), Some(255));
    // An end past the stored words finds nothing rather than indexing out of range.
    assert_eq!(last_open_before(&words, 64 * 6), None);
    assert_eq!(last_open_before(&[0u64; 3], 130), None);
}

// ------------------------------------------------------------------
// #3340: the string arm walks `SpecialMask` blocks instead of bytes.
// ------------------------------------------------------------------

/// The byte-at-a-time string scan this module used before #3340, kept
/// verbatim as an *independent* oracle: it shares no code with the block
/// classifier or `canonical_escape_len`, so a divergence in either shows
/// up as a disagreement here instead of being copied into both sides.
fn scan_json_string_span_bytewise_reference(
    bytes: &[u8],
    pos: usize,
) -> Option<(usize, usize, usize)> {
    debug_assert_eq!(bytes.get(pos), Some(&b'"'));
    let content_start = pos + 1;
    let mut i = content_start;
    loop {
        match *bytes.get(i)? {
            b'"' => {
                return Some((content_start, i, i + 1));
            }
            b'\\' => {
                let esc = *bytes.get(i + 1)?;
                match esc {
                    b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => i += 2,
                    b'u' => {
                        let hex = bytes.get(i + 2..i + 6)?;
                        if !hex
                            .iter()
                            .all(|h| h.is_ascii_digit() || matches!(h, b'a'..=b'f'))
                        {
                            return None;
                        }
                        let cp = hex.iter().fold(0u32, |acc, &h| {
                            let digit = if h.is_ascii_digit() {
                                h - b'0'
                            } else {
                                h - b'a' + 10
                            };
                            (acc << 4) | u32::from(digit)
                        });
                        if !matches!(cp, 0x00..=0x07 | 0x0B | 0x0E..=0x1F | 0x7F) {
                            return None;
                        }
                        i += 6;
                    }
                    // `/` (never escaped by jq's writer), any other letter,
                    // or an unrecognized byte after `\` -- all not
                    // canonical.
                    _ => return None,
                }
            }
            b if b < 0x20 || b == 0x7F => return None,
            // Every other byte -- ASCII, or any byte of a multi-byte UTF-8
            // sequence -- is one byte of literal content. UTF-8 validity is
            // deliberately *not* decided here; see this function's own doc
            // comment.
            _ => i += 1,
        }
    }
}

/// Builds one string literal around `body` and checks the block-walking
/// scan against the byte-loop oracle at every start offset it can sit at
/// inside a 64-byte block (the padding shifts the opening quote across
/// every lane and across the block boundary).
fn assert_string_scan_agrees(body: &[u8]) {
    for pad in 0..130usize {
        let mut doc = vec![b'['; 0];
        doc.extend(core::iter::repeat_n(b'1', pad));
        let pos = doc.len();
        doc.push(b'"');
        doc.extend_from_slice(body);
        doc.push(b'"');
        doc.extend_from_slice(b",1]");
        let expect = scan_json_string_span_bytewise_reference(&doc, pos);
        let got = scan_json_string_span(&doc, pos, &mut SpecialMask::new());
        assert_eq!(got, expect, "pad {pad} body {body:?}");
        // And with no closing quote at all: an unterminated string bails.
        let open = &doc[..doc.len() - 3];
        assert_eq!(
            scan_json_string_span(&open[..open.len() - 1], pos, &mut SpecialMask::new()),
            scan_json_string_span_bytewise_reference(&open[..open.len() - 1], pos),
            "unterminated, pad {pad} body {body:?}"
        );
    }
}

/// Plain strings of every length across and past two block boundaries, and
/// the same with one special of each kind (and one multi-byte character)
/// planted at every offset: the closing quote, a `\`-escape, a `\u` escape
/// and a control byte each land on every lane and straddle the boundary at
/// some offset.
#[test]
fn string_scan_agrees_with_the_bytewise_reference_across_block_boundaries_3340() {
    for len in 0..140usize {
        let plain = vec![b'a'; len];
        assert_string_scan_agrees(&plain);
    }
    let units: [&[u8]; 9] = [
        b"\\n",
        b"\\\"",
        b"\\\\",
        b"\\u0001",
        b"\\u007f",
        b"\\u001F",
        b"\\/",
        b"\x01",
        "\u{e9}\u{4e16}".as_bytes(),
    ];
    for unit in units {
        for at in (0..70usize).chain(120..134) {
            let mut body = vec![b'a'; at + 8];
            body.splice(at..at, unit.iter().copied());
            assert_string_scan_agrees(&body);
        }
    }
}

/// One mask carried across a whole document: many strings and keys, so
/// the cached block is reused, left behind and re-based dozens of times at
/// every offset. The expected answer is built from the byte-loop oracle one
/// string at a time (a document of `n` strings is canonical iff each
/// string is), so it shares nothing with the cache under test. The
/// alphabet only carries valid UTF-8 and no bare quote, so a body's
/// canonicality is the only thing that can fail the gate.
#[test]
fn gate_agrees_with_per_string_oracle_across_a_shared_mask_3340() {
    let alphabet: [&[u8]; 12] = [
        b"a",
        b"bc",
        b" ",
        b"\\n",
        b"\\\"",
        b"\\\\",
        b"\\u0000",
        b"\\u007f",
        b"\\u00e9",
        b"\\x",
        b"\x01",
        "\u{e9}".as_bytes(),
    ];
    let mut seed = 0x0123_4567_89AB_CDEFu64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..3000 {
        let count = 1 + (next() % 40) as usize;
        let mut bodies: Vec<Vec<u8>> = Vec::new();
        for _ in 0..count {
            let mut body = Vec::new();
            // Mostly short, so a 64-byte block holds several strings.
            let n = if next() % 4 == 0 {
                next() % 30
            } else {
                next() % 6
            };
            for _ in 0..n {
                body.extend_from_slice(alphabet[(next() >> 20) as usize % alphabet.len()]);
            }
            bodies.push(body);
        }
        let canonical = bodies.iter().all(|body| {
            let mut lit = vec![b'"'];
            lit.extend_from_slice(body);
            lit.push(b'"');
            scan_json_string_span_bytewise_reference(&lit, 0) == Some((1, lit.len() - 1, lit.len()))
        });
        // Array of strings, then an object whose (unique) keys and values are
        // both strings, so key and value scans share the cache.
        let mut array = vec![b'['];
        let mut object = vec![b'{'];
        for (k, body) in bodies.iter().enumerate() {
            if k > 0 {
                array.push(b',');
                object.push(b',');
            }
            array.push(b'"');
            array.extend_from_slice(body);
            array.push(b'"');
            object.extend_from_slice(format!("\"k{k}\":\"").as_bytes());
            object.extend_from_slice(body);
            object.push(b'"');
        }
        array.push(b']');
        object.push(b'}');
        for (shape, doc) in [("array", &array), ("object", &object)] {
            let expect = canonical.then_some(doc.len());
            assert_eq!(
                canonical_compact_jq_span_end(doc),
                expect,
                "round {round} {shape}: {:?}",
                String::from_utf8_lossy(doc)
            );
            // The same document padded in front, shifting every string
            // across a different set of block boundaries.
            let pad = (next() % 70) as usize;
            let mut padded = vec![b'['];
            padded.extend(core::iter::repeat_n(b'1', pad));
            padded.push(b',');
            let value_start = padded.len();
            padded.extend_from_slice(doc);
            padded.push(b']');
            let got = canonical_compact_jq_span_end(&padded[value_start..]);
            assert_eq!(got, expect, "round {round} {shape} pad {pad}");
        }
    }
}

/// Escape-dense text -- the shape #3168 lost on -- driven by a seeded
/// generator rather than a hand-picked list.
#[test]
fn string_scan_agrees_with_the_bytewise_reference_on_random_strings_3340() {
    let alphabet: [&[u8]; 14] = [
        b"a",
        b"b",
        b" ",
        b"\\n",
        b"\\t",
        b"\\\"",
        b"\\\\",
        b"\\u0000",
        b"\\u001f",
        b"\\u00e9",
        b"\\x",
        b"\x7f",
        b"\x1f",
        "\u{1f600}".as_bytes(),
    ];
    let mut seed = 0xDEAD_BEEF_CAFE_F00Du64;
    for _ in 0..4000 {
        let mut body = Vec::new();
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let n = (seed % 90) as usize;
        for _ in 0..n {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            body.extend_from_slice(alphabet[(seed >> 20) as usize % alphabet.len()]);
        }
        assert_string_scan_agrees(&body);
    }
}

/// A node-dense document for the #2168 tests below: ~12 interest bits
/// per 64-byte word in the number array, where the old fixed `rank / 8`
/// seed for `ib_select1_from` drifted furthest from the true word, plus
/// an object section so the walk covers keys and nested containers.
fn dense_document_2168() -> Vec<u8> {
    let mut json = String::from("{\"numbers\":[");
    for i in 0..4000 {
        if i > 0 {
            json.push(',');
        }
        json.push_str(&i.to_string());
    }
    json.push_str("],\"objects\":[");
    for i in 0..800 {
        if i > 0 {
            json.push(',');
        }
        json.push_str(&format!(
            "{{\"a\":{i},\"b\":\"s{i}\",\"c\":[{i},null,true]}}"
        ));
    }
    json.push_str("]}");
    json.into_bytes()
}

/// Every open paren in BP, in document order, as cursors -- the same
/// order `to_owned`, the #1755/#1953 validity walk and streaming output
/// resolve positions in.
fn document_order_cursors(root: JsonCursor<'_, Vec<u64>>) -> Vec<JsonCursor<'_, Vec<u64>>> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(c) = stack.pop() {
        out.push(c);
        // Push siblings first so children come off the stack before them.
        if let Some(next) = c.next_sibling() {
            stack.push(next);
        }
        if let Some(child) = c.first_child() {
            stack.push(child);
        }
    }
    out
}

/// `ib_select1_sequential` is `ib_select1_from` with a seed extrapolated
/// from the previous call (#2168). The seed is advisory -- gallop-then-
/// bisect is exact for any seed -- so the answer must match the pure
/// binary search `ib_select1` for every rank, in every access order:
/// forward, backward, and a scrambled order whose jumps land the seed
/// well off the true word. The exact-repeat fast path is covered by the
/// mechanism test below; the scrambled stride here revisits nothing.
#[test]
fn test_ib_select1_sequential_agrees_with_binary_search_in_every_order_2168() {
    let json = dense_document_2168();
    let index = JsonIndex::build(&json);
    let ones = index.ib_rank1(index.ib_len());
    assert!(
        ones > 5000,
        "document is not node-dense: {ones} interest bits"
    );

    for k in 0..ones {
        assert_eq!(
            index.ib_select1_sequential(k),
            index.ib_select1(k),
            "forward, rank {k}"
        );
    }
    for k in (0..ones).rev() {
        assert_eq!(
            index.ib_select1_sequential(k),
            index.ib_select1(k),
            "backward, rank {k}"
        );
    }
    // Deterministic scramble: a full-period LCG over 0..ones is overkill,
    // a large stride coprime with `ones` visits every rank once.
    let stride = 7919usize;
    let mut k = 0usize;
    for _ in 0..ones {
        assert_eq!(
            index.ib_select1_sequential(k),
            index.ib_select1(k),
            "scrambled, rank {k}"
        );
        k = (k + stride) % ones;
    }
    // Past the last set bit: both must decline, and the miss must not
    // poison the seed for the lookup after it.
    assert_eq!(index.ib_select1_sequential(ones), None);
    assert_eq!(index.ib_select1(ones), None);
    assert_eq!(index.ib_select1_sequential(0), index.ib_select1(0));
}

/// The cursor-level twin: a document-order walk's `text_position()`s
/// through the seeded path equal the pure-binary-search positions, and
/// so do positions asked *out* of order afterwards -- a `parent` step
/// back to an ancestor, a re-walk from the root.
#[test]
fn test_text_position_document_walk_matches_random_access_2168() {
    let json = dense_document_2168();
    let index = JsonIndex::build(&json);
    let cursors = document_order_cursors(index.root(&json));
    assert!(cursors.len() > 5000);

    let expected: Vec<Option<usize>> = cursors
        .iter()
        .map(|c| index.ib_select1(index.bp().rank1(c.bp_pos)))
        .collect();
    for (c, want) in cursors.iter().zip(&expected) {
        assert_eq!(c.text_position(), *want);
    }
    // Backward: the root, then every ancestor-shaped jump the walk above
    // left the seed pointing past.
    for (c, want) in cursors.iter().zip(&expected).rev() {
        assert_eq!(c.text_position(), *want);
    }
    // Positions really are document order, so the seed was exercised
    // rather than trivially reset at every step.
    let positions: Vec<usize> = expected.iter().map(|p| p.unwrap()).collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]));
}

/// The mechanism, not just the answer (#2168). The two tests above pass
/// for *any* seed policy, since gallop-then-bisect is exact whatever it
/// starts from; this one counts `ib_rank` probes, which is the only
/// thing the seed changes. The counter is compiled under `cfg(test)` as
/// well as `select-stats`, so this runs in every `cargo test` -- a
/// version gated on the feature alone would never have run in CI.
///
/// On this document the fixed `rank / 8` estimate this replaced sits up
/// to ~150 words from the true one and costs ~15 probes per lookup (a
/// gallop of ~8 and a bisect of ~7); reverting to it, or seeding from
/// the wrong unit (`pos` for a word), fails the bounds below.
#[test]
fn test_sequential_walk_costs_constant_probes_per_lookup_2168() {
    use crate::util::select_stats::{reset, snapshot, Site};
    let json = dense_document_2168();
    let index = JsonIndex::build(&json);
    let cursors = document_order_cursors(index.root(&json));

    // Document order: consecutive ranks, seed is the last answer's word.
    reset();
    for c in &cursors {
        let _ = c.text_position();
    }
    let forward = snapshot(Site::JsonIbSelectFrom);
    assert_eq!(forward.calls(), cursors.len() as u64);
    assert!(
        forward.max() <= 6,
        "a seeded document-order lookup should never need more than 6 probes; max was {}",
        forward.max()
    );

    // Reverse order: the seed extrapolates backward just as well -- a
    // draft that only reused the seed going forward fell back to
    // `rank / 8` here and paid ~15.
    reset();
    for c in cursors.iter().rev() {
        let _ = c.text_position();
    }
    let backward = snapshot(Site::JsonIbSelectFrom);
    assert!(
        backward.max() <= 6,
        "a seeded reverse-order lookup should never need more than 6 probes; max was {}",
        backward.max()
    );

    // An exact repeat answers from the cache: no probe is recorded at
    // all. A fresh index, so the root's rank is not already the cached
    // one from the reverse walk above.
    let fresh = JsonIndex::build(&json);
    let fresh_cursors = document_order_cursors(fresh.root(&json));
    reset();
    for c in &fresh_cursors {
        let _ = c.text_position();
        let _ = c.text_position();
    }
    let repeated = snapshot(Site::JsonIbSelectFrom);
    assert_eq!(
        repeated.calls(),
        fresh_cursors.len() as u64,
        "a repeated ask must not probe"
    );

    // Root then last, alternating -- the shape a base-node `key` between
    // two elements produces. Extrapolating from rank 0 at the document's
    // density lands near the last bit; a seed that stored the root's
    // word and galloped from there paid ~35.
    let ones = index.ib_rank1(index.ib_len());
    reset();
    for _ in 0..64 {
        let _ = index.ib_select1_sequential(0);
        let _ = index.ib_select1_sequential(ones - 1);
    }
    let alternating = snapshot(Site::JsonIbSelectFrom);
    assert!(
        alternating.max() <= 8,
        "a root/last alternation should stay within 8 probes; max was {}",
        alternating.max()
    );
}

#[test]
fn test_build_index() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    assert!(!index.bp().is_empty());
}

/// `DocumentCursor::line_comment`'s default impl (`document.rs`,
/// unconditionally `None`) is what every JSON cursor uses - JSON has no
/// comment syntax, so `JsonCursor` never overrides it. Its only
/// production caller (the `line_comment` jq builtin) switched to
/// `line_comment_checked` for YAML's #797 fix, which has its own
/// JSON-side default (`Ok(None)`) - this pins the older, still-public
/// default directly, since nothing else reaches it anymore.
#[test]
fn test_document_cursor_line_comment_default_is_none_for_json() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert_eq!(DocumentCursor::line_comment(&root), None);
}

/// `DocumentCursor::is_document_content`'s default (`document.rs`,
/// unconditionally `false`) is what every JSON cursor uses -- JSON has no
/// document-stream concept (no `---`/`...` boundaries), so `JsonCursor`
/// never overrides it. Its only production caller
/// (`to_owned_with_comments`, #2795 PR B) is only ever invoked with a
/// `YamlCursor` in practice (`yq_runner.rs`), so this pins the default
/// directly, mirroring `test_document_cursor_line_comment_default_is_none_for_json`
/// just above.
#[test]
fn test_document_cursor_is_document_content_default_is_false_for_json() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(!DocumentCursor::is_document_content(&root));
}

/// `DocumentCursor::head_comment_raw`/`foot_comment_raw`'s defaults
/// (`document.rs`, unconditionally empty) are what every JSON cursor
/// uses -- JSON has no standalone-comment concept, so `JsonCursor` never
/// overrides either. Both production call sites
/// (`to_owned_with_comments_at_depth`, #2795 PR B review) gate on
/// `document_has_standalone_comments`, whose own JSON default is
/// `false`, so neither is ever reached for JSON in practice -- this pins
/// both defaults directly, same rationale as the `is_document_content`
/// test just above.
#[test]
fn test_document_cursor_head_and_foot_comment_raw_defaults_are_empty_for_json() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(
        DocumentCursor::head_comment_raw(&root).is_empty(),
        "{:?}",
        DocumentCursor::head_comment_raw(&root)
    );
    assert!(
        DocumentCursor::foot_comment_raw(&root).is_empty(),
        "{:?}",
        DocumentCursor::foot_comment_raw(&root)
    );
}

/// `key_raw_source_span`'s non-`String` arm is unreachable via any real
/// evaluation path -- `key_display_string_kind` only calls it once
/// `string_decode_error()` is `Some`, which for this type is itself
/// only `Some` on the `String` arm (#1642) -- but the trait method
/// still needs an answer for every variant. Calls it directly on a
/// non-string value to pin that contract: no span to show for
/// something that was never a string in the first place.
#[test]
fn test_key_raw_source_span_is_none_for_non_string_value_1642() {
    let json = br"1";
    let index = JsonIndex::build(json);
    let value = index.root(json).value();
    assert!(matches!(value, StandardJson::Number(_)));
    assert_eq!(value.key_raw_source_span(), None);
}

/// `stream_json_as_yaml`'s scalar-string arm previously read
/// `raw_bytes()` (the source JSON bytes, quotes and escapes included)
/// instead of the decoded `as_str()` content, so a plain string value
/// got YAML-quoted a second time on top of its own JSON quoting --
/// `"hi"` came out as the four-character string `"hi"` (quotes as
/// content), which then needed its own YAML quoting: `"\"hi\""`.
#[test]
fn test_stream_json_as_yaml_string_value_not_double_quoted() {
    let json = br#"{"a": "hi"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let (field, _) = fields.uncons().unwrap();
    let mut buf = String::new();
    stream_json_as_yaml(&mut buf, field.value(), 0, 0).unwrap();
    assert_eq!(buf, "hi");
}

/// Same bug, but for an object key rather than a value -- a separate
/// (and separately buggy) code path in `stream_json_as_yaml`'s `Object`
/// arm, covering both its flow-style and block-style branches.
#[test]
fn test_stream_json_as_yaml_object_key_not_double_quoted() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let value = index.root(json).value();

    let mut flow = String::new();
    stream_json_as_yaml(&mut flow, value.clone(), 0, 0).unwrap();
    assert_eq!(flow, "{a: 1}");

    let mut block = String::new();
    stream_json_as_yaml(&mut block, value, 0, 2).unwrap();
    assert_eq!(block, "a: 1");
}

/// A key/value that itself needs YAML quoting (leading `:`, one of
/// `needs_json_yaml_quoting`'s special first characters) must be quoted
/// exactly once -- not left raw (ambiguous with a YAML mapping) and not
/// double-quoted by the bug the tests above pin.
#[test]
fn test_stream_json_as_yaml_string_needing_quotes_is_quoted_once() {
    let json = br#"{":a": ":b"}"#;
    let index = JsonIndex::build(json);
    let value = index.root(json).value();
    let mut buf = String::new();
    stream_json_as_yaml(&mut buf, value, 0, 0).unwrap();
    assert_eq!(buf, r#"{":a": ":b"}"#);
}

/// #1064: an exponent overflowing to `f64::INFINITY` (JSON has no
/// direct Infinity/NaN literal, so this is the only way to reach a
/// non-finite float through this parser) spells with yq's YAML-native
/// `.inf`/`-.inf`, not a bare `write!(out, "{f}")` -- this is the one
/// call site into `nonfinite_display_string` this issue's dedup can't
/// exercise through the CLI directly (the M2.5 streaming gate this
/// function backs doesn't trigger on a plain top-level `.` query), so
/// it's covered here at the unit level instead.
///
/// Internal-consistency pin only, not oracle-verified: this exact
/// input has no comparable real-tool behavior to check against (real
/// yq hard-errors on a JSON `1e400` input entirely, "value out of
/// range"; real jq, which never emits YAML, just echoes the literal
/// text unchanged). The trigger condition and overall shape here
/// predate #1064 -- this PR only changed which function computes the
/// resulting string, not when it's called or what it does.
#[test]
fn test_stream_json_as_yaml_overflow_exponent_spells_infinity() {
    let json = br#"{"a": 1e400, "b": -1e400}"#;
    let index = JsonIndex::build(json);
    let value = index.root(json).value();
    let mut buf = String::new();
    stream_json_as_yaml(&mut buf, value, 0, 0).unwrap();
    assert_eq!(buf, "{a: .inf, b: -.inf}");
}

/// #7425: the length every index holds, at its boundary. A longer text is held when its
/// counts are within `MAX_COUNT` (#7537).
#[test]
#[cfg(target_pointer_width = "64")]
fn can_index_holds_up_to_u32_max_bytes_7425() {
    assert_eq!(JsonIndex::MAX_TEXT_LEN, 4_294_967_295);
    assert!(JsonIndex::can_index(0));
    assert!(JsonIndex::can_index(u32::MAX as usize));
    assert!(!JsonIndex::can_index(u32::MAX as usize + 1));
    assert!(!JsonIndex::can_index(usize::MAX));
}

/// #7537: the ceiling is the count of interest bits, not the length, so a length past
/// `u32::MAX` with few set bits is held. `ib_len` is a plain parameter, so this needs no 4 GiB
/// allocation.
#[test]
#[cfg(target_pointer_width = "64")]
fn from_parts_holds_a_length_past_u32_max_with_few_interest_bits_7537() {
    let index = JsonIndex::from_parts(vec![1u64], u32::MAX as usize + 1, vec![0b01], 2);
    assert_eq!(index.ib_len(), u32::MAX as usize + 1);
    assert_eq!(index.ib_select1(0), Some(0));
    assert_eq!(index.ib_select1_sequential(0), Some(0));
}

/// #7537: the hint's 64-bit position keeps it at 12 bytes, 4-aligned, so it shares the
/// index's tail padding with `bridge_tokens` as the 8-byte hint did, instead of growing every
/// index by 8 bytes.
#[test]
fn the_sequential_hint_is_twelve_bytes_four_aligned_7537() {
    assert_eq!(core::mem::size_of::<SeqHint>(), 12);
    assert_eq!(core::mem::align_of::<SeqHint>(), 4);
}

/// #7537: the count ceiling at its boundary, `u32::MAX` set bits held and one more refused.
/// 512 MiB of words, so it runs with `large-tests` only.
#[test]
#[cfg(all(feature = "large-tests", target_pointer_width = "64"))]
fn the_interest_bit_count_ceiling_is_u32_max_7537() {
    let mut words = vec![u64::MAX; (u32::MAX as usize).div_ceil(64)];
    assert!(ones_exceed_max_count(&words));
    *words.last_mut().unwrap() >>= 1;
    assert!(!ones_exceed_max_count(&words));
}

/// #7537: the line/column answers for a text a line index cannot hold are the line index's
/// own, over every offset (and past the end) of texts with each kind of line break.
#[test]
fn the_scanned_line_columns_are_the_line_index_answers_7537() {
    let texts: [&[u8]; 9] = [
        b"",
        b"a",
        b"\n",
        b"a\nb",
        b"a\r\nb\rc\n",
        b"\r\n\r\n",
        b"{\n  \"a\": [1,\r\n 2]\n}\n",
        b"\r\r\n\n\rx",
        b"x\n\n\ny",
    ];
    for text in texts {
        let lines = crate::text::LineIndex::build(text);
        for offset in 0..text.len() + 3 {
            assert_eq!(
                scan_line_column(text, offset),
                lines.to_line_column(offset),
                "{text:?} at {offset}"
            );
        }
        for line in 0..6 {
            for column in 0..text.len() + 3 {
                assert_eq!(
                    scan_offset(text, line, column),
                    lines.to_offset(line, column),
                    "{text:?} at {line}:{column}"
                );
            }
        }
    }
}

/// `from_parts`'s success path -- the loading-from-serialized-parts
/// route (mmap, `SimpleJsonIndex::from_parts`'s own sibling test in
/// `simple_light.rs`) -- reconstructs an index that navigates
/// identically to the one it was extracted from. `bridge_tokens` isn't
/// serialized (`from_parts` always sets it `false`, matching `build`):
/// deliberate, since the only route to a `true` one is
/// `JsonIndex::build_reindex` over freshly-generated bridge text, never
/// data loaded back from a store (#3034).
#[test]
fn test_from_parts_round_trips_an_existing_index() {
    let json = br#"{"data":[1,2,3]}"#;
    let index = JsonIndex::build(json);

    let ib = index.ib().to_vec();
    let ib_len = index.ib_len();
    let bp = index.bp().words().to_vec();
    let bp_len = index.bp().len();

    let reconstructed = JsonIndex::from_parts(ib, ib_len, bp, bp_len);

    let orig_root = index.root(json);
    let new_root = reconstructed.root(json);
    assert_eq!(
        format!("{:?}", orig_root.value()),
        format!("{:?}", new_root.value())
    );
    let orig_child = orig_root.first_child().expect("object has a field");
    let new_child = new_root.first_child().expect("object has a field");
    assert_eq!(
        format!("{:?}", orig_child.value()),
        format!("{:?}", new_child.value())
    );
}

/// `Debug` is hand-written (not derived) so `seq_hint`, a navigation
/// cache, can be left out -- its own doc comment explains why a derived
/// impl would make two cursors that reached the same node by different
/// routes print differently. Exercised directly since nothing else in
/// the suite formats a `JsonIndex`.
#[test]
fn test_json_index_debug_omits_seq_hint_includes_bridge_tokens() {
    let json = br#"{"a":1}"#;
    let index = JsonIndex::build(json);
    let debug = format!("{index:?}");
    assert!(debug.contains("bridge_tokens: false"), "{debug}");
    assert!(!debug.contains("seq_hint"), "{debug}");

    let reindexed = JsonIndex::build_reindex(json);
    assert!(
        format!("{reindexed:?}").contains("bridge_tokens: true"),
        "{reindexed:?}"
    );
}

#[test]
fn test_root_cursor() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert_eq!(root.bp_position(), 0);
}

// #1576: `JsonCursor::stream_json` now implements `sort_keys` (via
// `stream_json_pretty`'s `effective_fields`-then-sort, mirroring
// `YamlCursor::stream_json_value`); `stream_yaml` still doesn't --
// see `test_stream_yaml_rejects_sort_keys` just below, unchanged.
#[test]
fn test_stream_json_sort_keys_1576() {
    let json = br#"{"b": 1, "a": 2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let mut out = String::new();
    root.stream_json(
        &mut out,
        IndentSpec::COMPACT,
        true,
        JsonConvention::Preserve,
    )
    .unwrap();
    assert_eq!(out, r#"{"a":2,"b":1}"#);

    // sort_keys: false on the same input still takes the normal
    // (compact, raw-echo) path, order unchanged.
    out.clear();
    root.stream_json(
        &mut out,
        IndentSpec::COMPACT,
        false,
        JsonConvention::Preserve,
    )
    .unwrap();
    assert_eq!(out, r#"{"b": 1, "a": 2}"#);
}

// #1576 review: `stream_json`'s own stray-`,`-in-an-empty-container check
// (`{,}`, `[,]`) only ever ran on the *root* value, because that was the
// only place in the call chain still holding the container's own cursor
// -- a nested empty container one level down silently "healed" into a
// valid-looking `[]`/`{}` instead of erroring, unlike `-S`'s DOM path and
// real jq (both reject `[,]` outright). `empty_container_gap_ok` closes
// this by running the same check wherever `stream_json_pretty`'s array/
// object arms still hold a child cursor for the container about to be
// recursed into.
#[test]
fn test_stream_json_pretty_nested_empty_array_stray_comma_1576() {
    let json = br#"{"a": [,]}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let mut out = String::new();
    let err = root
        .stream_json(
            &mut out,
            IndentSpec::COMPACT,
            false,
            JsonConvention::JqCompat,
        )
        .unwrap_err();
    assert!(matches!(err, StreamFailure::Decode(_)), "{err:?}");
}

#[test]
fn test_stream_json_pretty_nested_empty_object_stray_comma_1576() {
    let json = br"[1, {,}]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let mut out = String::new();
    let err = root
        .stream_json(
            &mut out,
            IndentSpec::COMPACT,
            false,
            JsonConvention::JqCompat,
        )
        .unwrap_err();
    assert!(matches!(err, StreamFailure::Decode(_)), "{err:?}");
}

// Control: a genuinely empty nested array/object (no stray token) must
// keep streaming cleanly -- `empty_container_gap_ok` must not flag every
// empty container, only one with unexplained content before its closer.
#[test]
fn test_stream_json_pretty_genuinely_empty_nested_containers_still_stream_1576() {
    let json = br#"{"a": [], "b": {}, "c": [1, {}, []]}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let mut out = String::new();
    root.stream_json(
        &mut out,
        IndentSpec::COMPACT,
        false,
        JsonConvention::JqCompat,
    )
    .unwrap();
    assert_eq!(out, r#"{"a":[],"b":{},"c":[1,{},[]]}"#);
}

// #1576 coverage: `scalar_end_pos`'s `false`/`null` arms are the two
// fixed-width literals whose byte length differs from `true`'s, and the
// trailing-comma check (`[1, false,]`) is wrong by one byte if either
// width is. The streaming array arm is the only caller, so the widths
// are pinned through it: a container whose *last* element is the
// literal under test, once well-formed and once with a stray trailing
// comma that only lands on `]` if the width was right.
#[test]
fn test_stream_json_pretty_scalar_end_pos_false_and_null_1576() {
    for (json, expected) in [
        (&b"[1, false]"[..], "[1,false]"),
        (&b"[1, null]"[..], "[1,null]"),
        (&b"[1, true]"[..], "[1,true]"),
    ] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let mut out = String::new();
        root.stream_json(
            &mut out,
            IndentSpec::COMPACT,
            false,
            JsonConvention::JqCompat,
        )
        .unwrap();
        assert_eq!(out, expected, "input {}", String::from_utf8_lossy(json));
    }

    for json in [&b"[1, false,]"[..], &b"[1, null,]"[..], &b"[1, true,]"[..]] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let mut out = String::new();
        let err = root
            .stream_json(
                &mut out,
                IndentSpec::COMPACT,
                false,
                JsonConvention::JqCompat,
            )
            .unwrap_err();
        assert!(
            matches!(err, StreamFailure::Decode(_)),
            "input {}: {err:?}",
            String::from_utf8_lossy(json)
        );
    }
}

// #1576 coverage: `trailing_gap_ok`'s loop can also run off the end of
// the text without ever meeting `close_char` -- an unterminated
// container. No document input reaches it (the semi-index rejects
// `[1` long before any streamer sees it), so the "ran out of text"
// answer is pinned directly: it must be `false` (not the `true` a
// whitespace-only tail gets), because a missing closer is exactly the
// malformation the check exists to catch.
#[test]
fn test_trailing_gap_ok_unterminated_container_1576() {
    assert!(trailing_gap_ok(b"[1]", 2, b']'), "closer present");
    assert!(
        trailing_gap_ok(b"[1 \n ]", 2, b']'),
        "whitespace then closer"
    );
    assert!(!trailing_gap_ok(b"[1", 2, b']'), "text ends before closer");
    assert!(
        !trailing_gap_ok(b"[1  ", 2, b']'),
        "whitespace then end of text, still no closer"
    );
    assert!(!trailing_gap_ok(b"[1,]", 2, b']'), "stray comma");
}

// #1576 coverage: `write_json_number`'s `JqCompat` fallback chain. The
// semi-index accepts a number *span* more leniently than RFC 8259, so a
// trailing-dot mantissa (`1.`) reaches `from_number_bytes`.
//
// `1.` matches real jq (`[1.]` -> `[1]`, jq 1.7.1) via the plain-`Float`
// fallback -- that spelling isn't preserved by either tool. `1.e999`
// used to diverge the same way (degrading to an infinite `Float` and
// printing the clamped `JqSemantics` stand-in instead of jq's own
// `1E+999`), but #2220 added a third escape to `from_number_bytes`
// (alongside the pre-existing leading-dot/leading-zero ones) that
// preserves a trailing dot immediately before an exponent marker the
// same way, so this now matches jq exactly via the `NumberLiteral`
// reformatting arm below instead of the non-finite one.
#[test]
fn test_stream_json_number_invalid_span_float_fallback_1576() {
    for (json, expected) in [
        (&b"[1.]"[..], "[1]"),
        (&b"[-1.]"[..], "[-1]"),
        (&b"[1.e999]"[..], "[1E+999]"),
        (&b"[-1.e999]"[..], "[-1E+999]"),
    ] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let mut out = String::new();
        root.stream_json(
            &mut out,
            IndentSpec::COMPACT,
            false,
            JsonConvention::JqCompat,
        )
        .unwrap();
        assert_eq!(out, expected, "input {}", String::from_utf8_lossy(json));
    }
}

// #1576 coverage: `write_json_string_pretty`'s escaping arms. The
// zero-copy fast path only fires for a span with no `\`, so an escaped
// string is what reaches the decode-and-re-encode tail -- and the arm
// taken there is `numbers`'s, not the output format's.
//
// #2209 corrected this comment's original claim that `Preserve` is
// "reachable from the CLI as `succinctly jq --preserve-input`": it is
// not, and believing it was is what let jq mode render strings through
// yq's table. `Preserve` reaches this writer only from `yq_runner.rs`
// (yq mode, which always passes it); jq mode passes `JqCompat`, or
// `JqPreserveInput` under `--preserve-input`. `\t` below is one of the
// code points both tables agree on, so this test is blind to that
// distinction by construction -- see
// `test_stream_json_escape_table_is_mode_not_preserve_input_2209` for
// the three code points where they differ.
#[test]
fn test_stream_json_escaped_string_both_conventions_1576() {
    let json = br#"{"a": "x\ty"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let mut out = String::new();
    root.stream_json(
        &mut out,
        IndentSpec::COMPACT,
        false,
        JsonConvention::JqCompat,
    )
    .unwrap();
    assert_eq!(out, r#"{"a":"x\ty"}"#);

    let mut out = String::new();
    root.stream_json(
        &mut out,
        IndentSpec::spaces(2),
        false,
        JsonConvention::Preserve,
    )
    .unwrap();
    assert_eq!(out, "{\n  \"a\": \"x\\ty\"\n}");
}

/// #2209: the escape table is a *mode* rule, not a `--preserve-input`
/// one. `JqPreserveInput` must agree with `JqCompat` and differ from
/// `Preserve` on exactly the three control-range code points the two
/// tables disagree on (0x08, 0x0c, DEL) -- three of the five pinned by
/// `jq::escape`'s own `conventions_differ_at_exactly_five_code_points`
/// (the other two, U+2028/U+2029, are multi-byte and out of scope for
/// this control-range check). Before #2209 jq
/// mode's `--preserve-input` selected `Preserve` and so produced the yq
/// column here, diverging from real jq on any navigation-only filter.
#[test]
fn test_stream_json_escape_table_is_mode_not_preserve_input_2209() {
    // The backslashes keep `write_json_string_pretty`'s zero-copy echo
    // from firing, so the re-encoding tail (the arm under test) runs.
    let json = br#"{"a": "\b\f\u007f"}"#;
    let index = JsonIndex::build(json);
    let render = |numbers| {
        let mut out = String::new();
        index
            .root(json)
            .stream_json(&mut out, IndentSpec::spaces(2), false, numbers)
            .unwrap();
        out
    };

    let jq = render(JsonConvention::JqCompat);
    let preserve_input = render(JsonConvention::JqPreserveInput);
    let yq = render(JsonConvention::Preserve);

    // jq's table: short forms kept, DEL escaped.
    assert!(jq.contains("\\b"), "jq lost the short form: {jq}");
    assert!(jq.contains("\\f"), "jq lost the short form: {jq}");
    assert!(jq.contains("\\u007f"), "jq left DEL raw: {jq}");
    // yq's table: long forms only, DEL left raw.
    assert!(yq.contains("\\u0008"), "yq table: {yq}");
    assert!(yq.contains("\\u000c"), "yq table: {yq}");
    assert!(yq.contains('\u{7f}'), "yq must leave DEL raw: {yq}");

    assert_eq!(
        preserve_input, jq,
        "--preserve-input must keep jq mode's own escape table"
    );
    assert_ne!(
        preserve_input, yq,
        "--preserve-input must never adopt yq's escape table"
    );
}

/// #2209: the fix must not cost `--preserve-input` its actual job.
/// Number spellings still survive verbatim under both preserving
/// conventions, and are canonicalized only by `JqCompat`.
#[test]
fn test_stream_json_preserve_input_still_preserves_numbers_2209() {
    let json = br#"{"n": 1e100}"#;
    let index = JsonIndex::build(json);
    let render = |numbers| {
        let mut out = String::new();
        index
            .root(json)
            .stream_json(&mut out, IndentSpec::spaces(2), false, numbers)
            .unwrap();
        out
    };

    assert!(render(JsonConvention::Preserve).contains("1e100"));
    assert!(render(JsonConvention::JqPreserveInput).contains("1e100"));
    assert!(render(JsonConvention::JqCompat).contains("1E+100"));
}

/// The *ground truth* `is_canonical_compact_jq_span` must agree with,
/// for the differential tests below (#2608): the re-render path
/// `stream_json` itself falls through to once neither of its two
/// raw-echo branches fires, called directly rather than through
/// `stream_json` -- calling `stream_json` here instead would make the
/// property trivially agree with itself now that its new echo branch
/// *is* `is_canonical_compact_jq_span`, defeating the whole point of
/// the check. Mirrors `stream_json`'s own tail exactly (its
/// `empty_container_gap_ok` guard, then `stream_json_pretty` at
/// `IndentSpec::COMPACT`/unsorted/`JqCompat`). `None` for empty input
/// (skips even building an index -- a zero-length document never
/// reaches this far in the real CLI path either, `find_json_values`
/// yields no values for it) and for anything `stream_json_pretty`
/// itself rejects.
///
/// Only the `is_canonical_compact_jq_span(doc) == true ==>
/// round-trips` direction is load-bearing (see the two differential
/// tests below) -- **not** the converse. Testing found a real,
/// pre-existing gap on the converse side, unrelated to #2608's own
/// code: `write_json_string_pretty`'s zero-copy echo
/// (`!escaped && !del_unsafe`) only special-cases a raw DEL byte
/// (`del_unsafe`, #2591); a raw *other* control byte (e.g. `0x01`)
/// left unescaped in the source slips through that same zero-copy
/// check uncaught, so this ground-truth renderer echoes it verbatim
/// -- where real `/usr/bin/jq 1.7.1` rejects the document outright
/// (`Invalid string: control characters from U+0000 through U+001F
/// must be escaped`). `is_canonical_compact_jq_span` still answers
/// `false` for that document (correctly, matching real jq's refusal
/// to treat it as valid input at all, not this renderer's own
/// leniency), so the gap never reaches the new echo path -- but it
/// does mean this helper cannot be trusted as a "definitely not
/// canonical" oracle, only a "definitely canonical" one. Not fixed
/// here: out of scope for #2608, which only adds an *echo* fast path
/// and must not change the unrelated re-render path's own behavior.
fn render_compact_jq_by_rerender(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() {
        return None;
    }
    let index = JsonIndex::build(bytes);
    let root = index.root(bytes);
    let value = root.value();
    if !empty_container_gap_ok(&root, &value) {
        return None;
    }
    let mut buf = String::new();
    stream_json_pretty(
        &mut buf,
        value,
        0,
        0,
        ' ',
        false,
        JsonConvention::JqCompat,
        0,
    )
    .ok()?;
    Some(buf.into_bytes())
}

/// Wraps `content` in `"`...`"` to make a JSON string token, from
/// explicit byte literals rather than a string/byte-string literal
/// containing backslash-escape *text* (#2608 review: an earlier draft
/// of the corpus below typed those directly and two entries came out
/// wrong in ways that were not obvious to spot by eye -- an intended
/// `A` source spelling silently ended up as the literal letter
/// `A`, and an intended `\t` ended up as an actual raw tab byte).
/// A `&[u8]` of individual byte literals (`b'\\'`, `b'u'`, `b'0'`, ...)
/// has no such failure mode: every element is either a plain ASCII
/// byte or the single well-known escape `b'\\'`, so what is on the
/// page is exactly what ends up in the compiled byte sequence.
fn json_string_token(content: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(content.len() + 2);
    v.push(b'"');
    v.extend_from_slice(content);
    v.push(b'"');
    v
}

/// The whole safety argument for `canonical_compact_jq_span_end`, run
/// against a hand-picked corpus covering every rule in its own doc
/// comment, split into three groups asserted differently -- and then
/// swept a fourth time, all three groups together, through
/// `stream_json`'s actual echo branch, which is the only assertion here
/// that covers the *whole* gate rather than one of its halves:
///
/// - **Canonical** entries get the full, strong check: the checker
///   must accept them (`is_canonical_compact_jq_span(doc)`) *and* the
///   ground-truth re-render must agree byte-for-byte
///   (`render_compact_jq_by_rerender(doc) == Some(doc)`) -- e.g.
///   live-checked against `/usr/bin/jq 1.7.1`: `1.0`/`0.10` land here
///   because jq preserves trailing zeros, despite looking
///   superficially like a reformat target.
/// - **Non-canonical** entries only assert the checker *declines*
///   them (`!is_canonical_compact_jq_span(doc)`) -- deliberately not
///   the round-trip side. That is the direction that actually
///   protects the new echo path (a decline can never cause wrong
///   output, only a missed fast path), and two entries in this group
///   (a raw control byte, an unterminated string) hit a pre-existing,
///   unrelated leniency in the hand-rolled test-only ground truth --
///   see `render_compact_jq_by_rerender`'s own doc comment -- that
///   would fail a round-trip assertion for reasons that have nothing
///   to do with `is_canonical_compact_jq_span` being wrong.
/// - **Invalid UTF-8** entries the predicate *accepts*, because the
///   scan certifies "canonical given valid UTF-8" and the gate's own
///   `from_utf8` supplies the given (#2608 follow-up; before that the
///   scan decoded every multi-byte sequence itself, at 34% of the
///   gate's cost, and these sat in the non-canonical group). What has
///   to hold for them is a property of the gate, not of the predicate,
///   so it is the cross-group sweep below that asserts it.
// The individual-byte-literal arrays below are deliberate, not an
// oversight clippy's `byte_char_slices` should collapse into a
// terser `b"..."` literal -- that terser form containing literal
// backslash-escape *text* is exactly what `json_string_token`'s own
// doc comment explains went wrong, twice, in an earlier draft.
#[test]
#[allow(clippy::byte_char_slices)]
fn is_canonical_compact_jq_span_agrees_with_rerender_2608() {
    // All 7 short escapes, one string: `"a\tb\nc\rd\be\ff\"g\\h"`.
    let all_short_escapes = json_string_token(&[
        b'a', b'\\', b't', b'b', b'\\', b'n', b'c', b'\\', b'r', b'd', b'\\', b'b', b'e', b'\\',
        b'f', b'f', b'\\', b'"', b'g', b'\\', b'\\', b'h',
    ]);
    // Every control code with no short form, spelled canonically.
    let u00xx_no_short_form = json_string_token(&[
        b'\\', b'u', b'0', b'0', b'0', b'0', b'\\', b'u', b'0', b'0', b'0', b'7', b'\\', b'u',
        b'0', b'0', b'0', b'b', b'\\', b'u', b'0', b'0', b'1', b'f', b'\\', b'u', b'0', b'0', b'7',
        b'f',
    ]);
    // `"a\/b"` -- jq's writer never escapes solidus.
    let escaped_solidus = json_string_token(&[b'a', b'\\', b'/', b'b']);
    // `"A"` -- decodes to 'A', which the writer would leave raw.
    let escaped_u0041 = json_string_token(&[b'\\', b'u', b'0', b'0', b'4', b'1']);
    // U+0008 spelled via \u -- decodes to a control code that *has* a short form
    // (`\b`); the writer would use that, never this spelling.
    let escaped_u0008_has_short_form = json_string_token(&[b'\\', b'u', b'0', b'0', b'0', b'8']);
    // uppercase hex digit, never emitted by the writer
    // (lowercase only).
    let escaped_uppercase_hex = json_string_token(&[b'\\', b'u', b'0', b'0', b'1', b'B']);
    // `"\uD800"` -- a lone surrogate half, outside the control/DEL set
    // entirely.
    let escaped_lone_surrogate = json_string_token(&[b'\\', b'u', b'D', b'8', b'0', b'0']);
    // Raw (unescaped) bytes the writer always escapes if present.
    let raw_control_byte = json_string_token(&[0x01]);
    let raw_del_byte = json_string_token(&[0x7f]);
    // Invalid UTF-8: a bare continuation byte, and a truncated 2-byte
    // lead with nothing (a valid continuation byte) after it.
    let invalid_utf8_bare_continuation = json_string_token(&[0x80]);
    let invalid_utf8_truncated_lead = json_string_token(&[0xC2]);

    let canonical: Vec<Vec<u8>> = vec![
        // -- scalars --
        b"0".to_vec(),
        b"-7".to_vec(),
        b"42".to_vec(),
        b"1000".to_vec(),
        b"-0".to_vec(),
        b"1.0".to_vec(), // live-verified: `1.0` -> `1.0` (jq preserves trailing zeros)
        b"0.10".to_vec(), // live-verified: `0.10` -> `0.10`
        b"12.345".to_vec(),
        b"9.999".to_vec(),
        b"true".to_vec(),
        b"false".to_vec(),
        b"null".to_vec(),
        b"[]".to_vec(),
        b"{}".to_vec(),
        b"\"\"".to_vec(),
        b"\"hello world\"".to_vec(),
        b"\" \"".to_vec(), // a literal space is plain printable content
        // -- escapes --
        all_short_escapes,
        u00xx_no_short_form,
        // -- nesting, mixed types, unsorted keys kept as-is --
        br#"{"b":2,"a":[1,2,3],"c":{"x":"y"},"d":null,"e":true,"f":false}"#.to_vec(),
        br#"[1,-2,3.5,0.25,true,false,null,"x",{"k":"v"}]"#.to_vec(),
    ];

    let non_canonical: Vec<Vec<u8>> = vec![
        // -- number spellings the formatter would rewrite --
        b"1e2".to_vec(),
        b"1E5".to_vec(),
        b"007".to_vec(),
        b"+7".to_vec(),
        b"1.".to_vec(),
        b"-000".to_vec(), // formatter rewrites to `-0`, not identity
        b"01.5".to_vec(),
        b"1.2.3".to_vec(),
        b"-".to_vec(),
        br"[1e2]".to_vec(),
        br#"{"n":007}"#.to_vec(),
        // -- string escape rules --
        escaped_solidus,
        escaped_u0041,
        escaped_u0008_has_short_form,
        escaped_uppercase_hex,
        escaped_lone_surrogate,
        raw_control_byte, // pre-existing renderer leniency -- see this test's own doc comment
        raw_del_byte,
        b"\"abc".to_vec(), // unterminated string -- same pre-existing leniency
        // -- duplicate keys, first/middle/last position --
        br#"{"a":1,"a":2}"#.to_vec(),
        br#"{"x":0,"a":1,"a":2,"b":3}"#.to_vec(),
        br#"{"a":1,"b":2,"a":3}"#.to_vec(),
        // -- structural malformation (#1677/#1676/#2594-style) --
        b"[1,,2]".to_vec(),
        b"{,}".to_vec(),
        b"[,]".to_vec(),
        b"[1,2,]".to_vec(),
        br#"{"a":1,}"#.to_vec(),
        br#"{"a"1}"#.to_vec(),
        br#"{"a" :1}"#.to_vec(), // valid JSON, but not *compact* -- extra space before `:`
        br"[1, 2]".to_vec(),     // valid JSON, but not compact -- space after `,`
        b"123abc".to_vec(),      // trailing garbage past the number token
        b" 123".to_vec(),        // leading garbage before the value starts
        b"".to_vec(),            // empty input
    ];

    // The third group: structurally canonical, but not valid UTF-8. The
    // predicate accepts these (#2608 follow-up moved the UTF-8 decision
    // out of the scan and onto the caller's single `from_utf8`), and
    // the gate still declines them -- which is the assertion that
    // matters, and the one the loop over all three groups makes.
    let utf8_rejected: Vec<Vec<u8>> =
        vec![invalid_utf8_bare_continuation, invalid_utf8_truncated_lead];

    for doc in &canonical {
        assert!(
            is_canonical_compact_jq_span(doc),
            "expected canonical: {:?} (as text: {})",
            doc,
            String::from_utf8_lossy(doc)
        );
        assert_eq!(
            render_compact_jq_by_rerender(doc).as_deref(),
            Some(doc.as_slice()),
            "expected round-trip: {:?} (as text: {})",
            doc,
            String::from_utf8_lossy(doc)
        );
    }
    for doc in &non_canonical {
        assert!(
            !is_canonical_compact_jq_span(doc),
            "expected non-canonical: {:?} (as text: {})",
            doc,
            String::from_utf8_lossy(doc)
        );
    }
    // Acceptance is a decision of `stream_json`'s echo branch, not of
    // the predicate alone -- it also resolves the node's start, lets
    // the scan report the end, and runs `from_utf8` over the result
    // (#2608 follow-up). Drive that branch over the same corpus and
    // require it to agree with the fall-through re-render for every
    // entry in *both* groups, which is the only property the echo is
    // ever allowed to have.
    for doc in &utf8_rejected {
        assert!(
            is_canonical_compact_jq_span(doc),
            "expected structurally canonical: {:?} (as text: {})",
            doc,
            String::from_utf8_lossy(doc)
        );
        assert!(
            core::str::from_utf8(doc).is_err(),
            "sanity: this group is the invalid-UTF-8 one: {doc:?}"
        );
    }
    for doc in canonical
        .iter()
        .chain(non_canonical.iter())
        .chain(utf8_rejected.iter())
    {
        assert_eq!(
            render_compact_jq_through_gate(doc),
            render_compact_jq_by_rerender(doc).map(|b| String::from_utf8_lossy(&b).into_owned()),
            "gate vs re-render: {:?} (as text: {})",
            doc,
            String::from_utf8_lossy(doc)
        );
    }
}

/// The render `stream_json`'s own #2608 echo branch produces for the
/// document's root value -- i.e. the gate exactly as the CLI reaches
/// it (compact, unsorted, `JqCompat`), scan and `from_utf8` included --
/// or `None` when it fails. The companion to
/// `render_compact_jq_by_rerender` above, which deliberately calls the
/// *fall-through* path instead so the two can be compared.
fn render_compact_jq_through_gate(doc: &[u8]) -> Option<String> {
    let index = JsonIndex::build(doc);
    let root = index.root(doc);
    let mut out = String::new();
    root.stream_json(
        &mut out,
        IndentSpec::COMPACT,
        false,
        JsonConvention::JqCompat,
    )
    .ok()?;
    Some(out)
}

/// #3167: the one-pass number arm accepts exactly what the two-pass
/// rule it replaced accepted, and ends the span in the same place: the
/// greedy [`nested_number_span`], then [`is_jq_canonical_number`] over
/// it. Every token of up to four bytes over the greedy class plus the
/// digits that exercise the prefix rules (`0`, `1`, `9`), followed by
/// each of the 256 byte values and by end of input; five-byte tokens
/// against the class bytes and a delimiter; the `0.000000x` spellings
/// decNumber prints in scientific notation. Each accepted token is then
/// checked inside an array and as an object value too, through the
/// whole gate, so the loops' inlined dispatch is covered.
#[test]
fn scan_canonical_number_agrees_with_the_two_pass_rule_3167() {
    fn two_pass(bytes: &[u8], pos: usize) -> Option<usize> {
        let end = nested_number_span(bytes, pos);
        (end != pos && is_jq_canonical_number(&bytes[pos..end])).then_some(end)
    }
    const ALPHABET: &[u8] = b"019.eE+-";
    let mut by_len: Vec<Vec<Vec<u8>>> = vec![vec![Vec::new()]];
    for len in 1..=5 {
        let next = by_len[len - 1]
            .iter()
            .flat_map(|t| {
                ALPHABET.iter().map(move |&b| {
                    let mut u = t.clone();
                    u.push(b);
                    u
                })
            })
            .collect();
        by_len.push(next);
    }
    let all_bytes: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
    let short_suffixes: Vec<Vec<u8>> = ALPHABET.iter().chain(b",]} x").map(|&b| vec![b]).collect();
    let mut cases: Vec<(Vec<u8>, &[Vec<u8>])> = Vec::new();
    for tokens in &by_len[1..=4] {
        for t in tokens {
            cases.push((t.clone(), &all_bytes));
        }
    }
    for t in &by_len[5] {
        cases.push((t.clone(), &short_suffixes));
    }
    for spelling in [
        "0.000001",
        "0.0000001",
        "0.0000010",
        "0.000000",
        "0.0000000",
        "-0.0000001",
        "1.0000001",
        "10.0000001",
        "-inf",
        "nan",
        "-nan",
        "+1",
        "01",
        "-01",
        "1.2.3",
    ] {
        cases.push((spelling.as_bytes().to_vec(), &all_bytes));
    }
    let (mut checked, mut accepted) = (0usize, 0usize);
    for (token, suffixes) in &cases {
        // Only a token whose first byte routes to the number arm.
        if !matches!(token.first(), Some(b'-' | b'0'..=b'9')) {
            continue;
        }
        for suffix in suffixes.iter().map(Vec::as_slice).chain([&b""[..]]) {
            let doc: Vec<u8> = [token.as_slice(), suffix].concat();
            let want = two_pass(&doc, 0);
            assert_eq!(
                scan_canonical_number(&doc, 0),
                want,
                "{:?}",
                String::from_utf8_lossy(&doc)
            );
            checked += 1;
            accepted += usize::from(want.is_some());
        }
        // In container context, through the whole gate: the token is a
        // canonical element exactly when the two-pass rule ends it at
        // the closing bracket.
        for (open, close) in [(&b"["[..], &b"]"[..]), (b"{\"k\":", b"}"), (b"[0,", b",1]")] {
            let doc: Vec<u8> = [open, token.as_slice(), close].concat();
            let at = open.len();
            let element_ok = two_pass(&doc, at) == Some(at + token.len());
            assert_eq!(
                canonical_compact_jq_span_end(&doc) == Some(doc.len()),
                element_ok,
                "{:?}",
                String::from_utf8_lossy(&doc)
            );
        }
    }
    // The matrix must reach both answers, or it proves nothing.
    assert!(
        checked > 500_000 && accepted > 1_000,
        "{checked} {accepted}"
    );
}

/// The echo branch no longer asks the cursor for its raw span; it takes
/// the node's start and lets the canonical scan report the end
/// (`canonical_compact_jq_span_end`, #2608 follow-up). That makes
/// "stops exactly at the value's last byte" a property of the *scanner*
/// rather than of `text_range`, so it needs its own pin: every document
/// below has something after the root value that must not be echoed --
/// the trailing newline every real file ends with, a second top-level
/// document (`jq` reads a stream, not one value), and outright garbage.
///
/// Asserted two ways: against the literal expected bytes, and against
/// the unchanged re-render path, which is the behaviour the echo is
/// only ever allowed to be a faster spelling of.
#[test]
fn canonical_echo_stops_at_the_value_end_2608() {
    for (doc, want) in [
        (&b"{\"a\":1}\n"[..], "{\"a\":1}"),
        (&b"[1,2,3]\n\n"[..], "[1,2,3]"),
        (&b"\"hi\"\n"[..], "\"hi\""),
        (&b"12\n"[..], "12"),
        (&b"true\n"[..], "true"),
        (&b"null\n"[..], "null"),
        // A second top-level value: `jq` treats the input as a stream,
        // and this cursor is the *first* value in it.
        (&b"{\"a\":1} {\"b\":2}"[..], "{\"a\":1}"),
        (&b"[1] [2]"[..], "[1]"),
        (&b"1 2"[..], "1"),
        // Trailing garbage: the token still ends where its own grammar
        // says it does.
        (&b"{\"a\":1}xyz"[..], "{\"a\":1}"),
    ] {
        assert_eq!(
            render_compact_jq_through_gate(doc).as_deref(),
            Some(want),
            "gate echo for {:?}",
            String::from_utf8_lossy(doc)
        );
        assert_eq!(
            render_compact_jq_by_rerender(doc)
                .as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned()),
            Some(want.to_string()),
            "re-render for {:?}",
            String::from_utf8_lossy(doc)
        );
    }

    // A keyword's own grammar is the whole-token rule (#3035), so
    // `truexyz` is *not* a canonical `true` followed by garbage -- jq
    // reports `Invalid literal` for it. The echo must decline and the
    // re-render must error, so both halves of the safety argument agree
    // on `None`: the gate may only ever be a faster spelling of the
    // re-render, never a looser one.
    for doc in [&b"truexyz"[..], &b"falsezzz"[..], &b"nullx"[..]] {
        assert_eq!(
            render_compact_jq_through_gate(doc).as_deref(),
            None,
            "gate decline on malformed keyword {:?}",
            String::from_utf8_lossy(doc)
        );
        assert_eq!(
            render_compact_jq_by_rerender(doc).as_deref(),
            None,
            "re-render decline on malformed keyword {:?}",
            String::from_utf8_lossy(doc)
        );
    }
}

/// A canonical compact object of `keys` fields, `"k0000":0` through
/// `"k{keys-1}":{keys-1}` in order -- except that when `duplicate` is
/// `Some((first, repeat))`, field `repeat` carries field `first`'s
/// *key* (and its own value), making the object carry exactly one
/// duplicate key at a chosen pair of positions.
///
/// Every key is the same length and starts with the same byte, so
/// `key_span_fingerprint` separates them on their last content byte
/// alone and two keys ten apart collide -- which is deliberate: it is
/// the pairwise tier's span-comparison fallback, not its fingerprint
/// compare, that has to settle those, and a corpus of keys that all
/// differed in length would never reach it.
fn wide_canonical_object(keys: usize, duplicate: Option<(usize, usize)>) -> Vec<u8> {
    let mut out = String::from("{");
    for i in 0..keys {
        if i > 0 {
            out.push(',');
        }
        let named = match duplicate {
            Some((first, repeat)) if i == repeat => first,
            _ => i,
        };
        out.push_str(&format!("\"k{named:04}\":{i}"));
    }
    out.push('}');
    out.into_bytes()
}

/// What jq prints for [`wide_canonical_object`]'s output: identical to
/// it when there is no duplicate, and otherwise the collapse -- the
/// repeated key keeps its *first* position and takes its *last* value,
/// and the later field disappears.
fn wide_object_expectation(keys: usize, duplicate: Option<(usize, usize)>) -> String {
    let mut out = String::from("{");
    let mut first_field = true;
    for i in 0..keys {
        if duplicate.is_some_and(|(_, repeat)| i == repeat) {
            continue;
        }
        if !first_field {
            out.push(',');
        }
        first_field = false;
        let value = match duplicate {
            Some((first, repeat)) if i == first => repeat,
            _ => i,
        };
        out.push_str(&format!("\"k{i:04}\":{value}"));
    }
    out.push('}');
    out
}

/// `scan_canonical_object`'s duplicate-key check has *two* tiers
/// (#2608 review): the first `PAIRWISE_SPAN_SCAN_LIMIT` keys are
/// compared pairwise with no allocation, and the key that overflows
/// that limit hands the rest of the object to
/// `scan_canonical_object_wide`, which collects every later key's hash
/// for one exactly sized table (#3333). Nothing else in this module's tests reaches the second
/// tier -- the corpus above tops out at six keys and the fuzz
/// generator's objects are narrow -- so the seeding, the table tier
/// and the *cross-tier* duplicate detection went unexercised.
///
/// Both sides of the boundary, in both directions:
/// - **Distinct keys**, at 17 (one past the limit, the seeding case),
///   20 and 40 keys: the whole span still certifies, and the
///   ground-truth re-render still reproduces it byte for byte.
/// - **One duplicate**, placed at every interesting pair of positions:
///   `(16, 17)` is the key that *seeds* the table repeated by the
///   first key to use it; `(1, 17)` and `(1, 20)` are a pairwise-tier
///   key found again by the table; `(17, 18)` and `(17, 20)` are both
///   halves inside the table tier. Every one must be *declined* --
///   echoing a span whose object carries a duplicate key would print
///   a field jq collapses away -- and the gate must then produce the
///   collapse the re-render produces.
///
/// The duplicate expectations are spelled out rather than compared
/// only against the re-render: `assert_eq!(gate, rerender)` alone
/// would pass just as happily if *both* wrongly echoed the duplicate.
#[test]
fn canonical_object_key_tiers_2608() {
    for keys in [17usize, 20, 40, 300] {
        let doc = wide_canonical_object(keys, None);
        assert!(
            is_canonical_compact_jq_span(&doc),
            "expected canonical at {keys} keys: {}",
            String::from_utf8_lossy(&doc)
        );
        assert_eq!(
            render_compact_jq_by_rerender(&doc).as_deref(),
            Some(doc.as_slice()),
            "expected round-trip at {keys} keys"
        );
        assert_eq!(
            render_compact_jq_through_gate(&doc),
            Some(wide_object_expectation(keys, None)),
            "gate echo at {keys} keys"
        );
    }

    for (keys, first, repeat) in [
        (20usize, 16usize, 17usize),
        (20, 1, 17),
        (24, 1, 20),
        (20, 17, 18),
        (24, 17, 20),
        // #3333: the table tier settles at the closing `}`, so a repeat
        // must be found when it is the object's *last* key, whether
        // it repeats a pairwise-tier key or a table-tier one, and
        // however wide the object has grown by then.
        (20, 0, 19),
        (20, 16, 19),
        (300, 0, 299),
        (300, 17, 299),
        (300, 150, 151),
    ] {
        let duplicate = Some((first, repeat));
        let doc = wide_canonical_object(keys, duplicate);
        assert!(
            !is_canonical_compact_jq_span(&doc),
            "a duplicate key at ({first}, {repeat}) of {keys} must not certify: {}",
            String::from_utf8_lossy(&doc)
        );
        let want = wide_object_expectation(keys, duplicate);
        assert_eq!(
            render_compact_jq_through_gate(&doc),
            Some(want.clone()),
            "gate must re-render the collapse at ({first}, {repeat}) of {keys}"
        );
        assert_eq!(
            render_compact_jq_by_rerender(&doc).map(|b| String::from_utf8_lossy(&b).into_owned()),
            Some(want),
            "re-render at ({first}, {repeat}) of {keys}"
        );
    }
}

/// The table tier's width ceiling (#2608 review, #3333, #7293):
/// [`KeyHashes`] stops growing at its own ceiling, so from
/// `KeyHashes::SATURATING_KEYS` keys `scan_canonical_object_wide` settles
/// its list by sorting it (`shared_key_hashes_if_any`) rather than through a
/// table. Until #7293 it declined there, so every caller re-walked an
/// object it had already hashed 786,432 keys of.
///
/// The width is not negotiable -- `KeyHashes::MAX_SLOTS * 3 / 4`
/// exactly, the point `src/jq/document.rs`'s own
/// `key_hashes_stops_growing_at_the_ceiling_1588` pins -- so this
/// document is ~9 MB and this is deliberately the only test here that
/// builds one. Both sides of the ceiling certify a no-repeat object, a
/// repeat on either side is still found (the last key repeating the
/// first, so the sort must compare the two ends of the list), and the
/// gate prints the document either way, because the re-render of a
/// canonical span *is* that span.
#[test]
fn canonical_echo_settles_a_saturating_object_by_sort_7293() {
    // `KeyHashes::MAX_SLOTS` (`1 << 20`) * 3/4: the key count at which
    // `insert` would next have doubled a table already at its ceiling,
    // so `saturated()` first answers `true`. Spelled out here as an
    // oracle independent of the constant the scan uses, and checked
    // against it on the next line.
    const SATURATES_AT: usize = 786_432;
    assert_eq!(KeyHashes::SATURATING_KEYS, SATURATES_AT);

    fn object(keys: usize, last: Option<&str>) -> Vec<u8> {
        let mut doc = String::with_capacity(keys * 13);
        doc.push('{');
        for i in 0..keys {
            if i > 0 {
                doc.push(',');
            }
            match last {
                Some(key) if i == keys - 1 => doc.push_str(&format!("\"{key}\":1")),
                _ => doc.push_str(&format!("\"k{i:06}\":0")),
            }
        }
        doc.push('}');
        doc.into_bytes()
    }

    for keys in [SATURATES_AT - 1, SATURATES_AT, SATURATES_AT + 1] {
        let doc = object(keys, None);
        assert!(
            is_canonical_compact_jq_span(&doc),
            "{keys} distinct keys certify on either side of the ceiling"
        );
        assert_eq!(
            render_compact_jq_through_gate(&doc),
            Some(String::from_utf8_lossy(&doc).into_owned()),
            "the re-render of a canonical span is the span ({keys} keys)"
        );
        let repeat = object(keys, Some("k000000"));
        assert!(
            !is_canonical_compact_jq_span(&repeat),
            "a last key repeating the first declines at {keys} keys"
        );
        // #7310: and says it declined on the keys alone, on either side
        // of the ceiling (the table below it, the sort from it).
        assert_eq!(
            canonical_compact_jq_scan_at_depth(&repeat, 0),
            CanonicalScan::RepeatedKeys {
                end: repeat.len(),
                shared: vec![key_hash(b"k000000")],
            },
            "a repeat at {keys} keys is reported as one"
        );
        // And is printed as jq collapses it: the first key takes the last
        // one's value, and the last goes (#7310, the plan built from the
        // scan's hashes on either side of the ceiling).
        let mut want = String::from_utf8(object(keys - 1, None)).unwrap();
        want.replace_range(.."{\"k000000\":0".len(), "{\"k000000\":1");
        assert_eq!(
            render_compact_jq_through_gate(&repeat),
            Some(want),
            "the collapse of a repeat at {keys} keys"
        );
    }
}

/// #7310: [`canonical_compact_jq_scan_at_depth`] reports
/// [`CanonicalScan::RepeatedKeys`] for exactly the value that is a wide
/// object declining on its own keys' hashes, and nothing else the scan
/// declines, and hands back exactly the hashes that repeat. A wrong
/// `RepeatedKeys` would send a malformed object past the walk that refuses
/// it, so every neighbour of the one shape that earns it is held to
/// `Declined`: a fault before or after the repeated key, a fault inside a
/// later value, and an object that never closes. A repeat in a nested
/// object is [`CanonicalScan::NestedRepeatedKeys`] when the value is
/// canonical around it (#7366), and every neighbour of that is `Declined`
/// too: a second such object, the value's own repeat after one, a fault
/// anywhere else.
#[test]
fn canonical_scan_reports_only_its_own_keys_repeat_7310() {
    let repeated =
        |doc: &str, depth: usize| match canonical_compact_jq_scan_at_depth(doc.as_bytes(), depth) {
            CanonicalScan::RepeatedKeys { end, shared } => Some((end, shared)),
            _ => None,
        };
    let repeat = wide_canonical_object(40, Some((3, 30)));
    let repeat = String::from_utf8(repeat).unwrap();
    let want = Some((repeat.len(), vec![key_hash(b"k0003")]));
    assert_eq!(repeated(&repeat, 0), want);
    // The starting depth is the caller's, and the record is compared to it.
    assert_eq!(repeated(&repeat, 7), want);
    // Two repeated keys, one of them three times: each hash once, sorted.
    let doc = wide_canonical_object(40, Some((3, 30)))
        .into_iter()
        .map(char::from)
        .collect::<String>()
        .replacen("\"k0031\"", "\"k0017\"", 1)
        .replacen("\"k0032\"", "\"k0017\"", 1);
    let mut both = vec![key_hash(b"k0003"), key_hash(b"k0017")];
    both.sort_unstable();
    assert_eq!(repeated(&doc, 0), Some((doc.len(), both)));
    // An escaped key is hashed as written, escape and all.
    let escaped = repeat.replace("\"k0003\"", "\"k\\n3\"");
    assert_eq!(
        repeated(&escaped, 0),
        Some((escaped.len(), vec![key_hash(b"k\\n3")]))
    );
    // A canonical object is still `Canonical`.
    let clean = String::from_utf8(wide_canonical_object(40, None)).unwrap();
    assert_eq!(
        canonical_compact_jq_scan_at_depth(clean.as_bytes(), 0),
        CanonicalScan::Canonical(clean.len())
    );
    // The whole span is the object's even with bytes after it.
    let trailing = format!("{repeat} 1");
    assert_eq!(repeated(&trailing, 0), want);
    // A repeat among the first `PAIRWISE_SPAN_SCAN_LIMIT` keys is the table tier's from the
    // repeated key on, so it is recorded the same (#7355): in an object of two, ten and forty
    // keys, the first key repeated by the second, by the last and by one past the pairwise tier.
    for (keys, first, again) in [
        (2, 0, 1),
        (10, 2, 7),
        (40, 2, 7),
        (PAIRWISE_SPAN_SCAN_LIMIT, 0, PAIRWISE_SPAN_SCAN_LIMIT - 1),
        (PAIRWISE_SPAN_SCAN_LIMIT + 3, 4, PAIRWISE_SPAN_SCAN_LIMIT),
    ] {
        let doc = String::from_utf8(wide_canonical_object(keys, Some((first, again)))).unwrap();
        let key = alloc::format!("k{first:04}");
        assert_eq!(
            repeated(&doc, 0),
            Some((doc.len(), vec![key_hash(key.as_bytes())])),
            "{doc}"
        );
        // A fault after the repeat still declines the span with no record.
        let faulty = doc.replacen(&alloc::format!(":{}", keys - 1), ":1e3", 1);
        assert_eq!(
            canonical_compact_jq_scan_at_depth(faulty.as_bytes(), 0),
            CanonicalScan::Declined,
            "{faulty}"
        );
    }

    // A repeat in an object further in is that object's record, and the
    // scan goes on past it to certify the rest of the value (#7366): the
    // object found by the wide tier and by the pairwise one (`early`), as an
    // element, a member, deeper, and with a wide value after it.
    let early = String::from_utf8(wide_canonical_object(10, Some((2, 7)))).unwrap();
    let nested_record =
        |doc: &str, depth: usize| match canonical_compact_jq_scan_at_depth(doc.as_bytes(), depth) {
            CanonicalScan::NestedRepeatedKeys { end, object } => Some((end, *object)),
            _ => None,
        };
    let wide_tail = String::from_utf8(wide_canonical_object(40, None)).unwrap();
    for (object, shared) in [(&repeat, key_hash(b"k0003")), (&early, key_hash(b"k0002"))] {
        for (before, after, level) in [
            ("[", "]", 1),
            ("{\"a\":", "}", 1),
            ("[1,", ",2]", 1),
            ("{\"x\":[true,{\"y\":", "}],\"z\":null}", 3),
            ("[[", alloc::format!("],{wide_tail}]").as_str(), 2),
        ] {
            let doc = format!("{before}{object}{after}");
            let want = NestedRepeat {
                start: before.len(),
                end: before.len() + object.len(),
                level,
                shared: vec![shared],
            };
            assert_eq!(
                nested_record(&doc, 0),
                Some((doc.len(), want.clone())),
                "{doc}"
            );
            // The level is counted from the value, whatever depth it starts at.
            assert_eq!(nested_record(&doc, 5), Some((doc.len(), want)), "{doc}");
            // The scans that do not read the record decline at the object.
            assert_eq!(canonical_compact_jq_span_end(doc.as_bytes()), None, "{doc}");
        }
    }
    // One such object is recorded, and its value certified around it; a
    // second, or the value itself repeating a key after one, or any later
    // fault, declines the value. So does an earlier one, which ends the scan.
    let declined_around = [
        format!("[{repeat},{early}]"),
        format!("[{early},{early}]"),
        format!("[{early},[{repeat}]]"),
        format!("{{\"a\":{early},\"a\":1}}"),
        format!("{{\"a\":{early},\"b\":1,\"a\":1}}"),
        format!("[{early},1e3]"),
        format!("[{early},1 ]"),
        format!("[1e3,{early}]"),
        format!("[{early}"),
    ];
    for doc in &declined_around {
        assert_eq!(
            canonical_compact_jq_scan_at_depth(doc.as_bytes(), 0),
            CanonicalScan::Declined,
            "{doc}"
        );
    }
    // An object of a wide tier recorded inside it is what declines the
    // outer one, which is no record of its own.
    let wide_around = String::from_utf8(wide_canonical_object(40, None))
        .unwrap()
        .replacen(":7,", &alloc::format!(":{early},"), 1);
    let Some((end, object)) = nested_record(&wide_around, 0) else {
        panic!("{wide_around}");
    };
    assert_eq!(end, wide_around.len());
    assert_eq!(&wide_around[object.start..object.end], early);

    let declined = [
        // A fault ahead of the closing brace ends the scan first: in a
        // value before the repeat, after it, in a key, a stray space.
        repeat.replacen(":1,", ":1e3,", 1),
        repeat.replacen(":31,", ":1e3,", 1),
        repeat.replacen(":31,", ":[1 ],", 1),
        repeat.replacen("\"k0035\"", "\"k\\/35\"", 1),
        repeat.replacen(",\"k0039\"", ", \"k0039\"", 1),
        // Never closes, and so never settles its hashes.
        repeat[..repeat.len() - 1].to_owned(),
        format!("{},", &repeat[..repeat.len() - 1]),
    ];
    for doc in &declined {
        assert_eq!(
            canonical_compact_jq_scan_at_depth(doc.as_bytes(), 0),
            CanonicalScan::Declined,
            "{doc}"
        );
    }
    // A nested object's repeat is `RepeatedKeys` only when it is the value
    // asked about: from its parent it is the text around it (#7366).
    let nested = format!("{{\"a\":{repeat}}}");
    let index = JsonIndex::build(nested.as_bytes());
    let inner = index.root(nested.as_bytes()).first_child().unwrap();
    let inner = inner.next_sibling().unwrap();
    assert_eq!(
        inner.canonical_compact_scan(1),
        CanonicalSpan::RepeatedKeys {
            start: 5,
            span: &nested[5..nested.len() - 1],
            shared: vec![key_hash(b"k0003")],
        }
    );
    assert_eq!(
        index.root(nested.as_bytes()).canonical_compact_scan(0),
        CanonicalSpan::NestedRepeatedKeys {
            span: &nested,
            object: Box::new(NestedRepeat {
                start: 5,
                end: nested.len() - 1,
                level: 1,
                shared: vec![key_hash(b"k0003")],
            }),
        }
    );
    let element = format!("[0,{nested}]");
    let index = JsonIndex::build(element.as_bytes());
    let second = index.root(element.as_bytes()).first_child().unwrap();
    let second = second.next_sibling().unwrap();
    assert!(matches!(
        second.canonical_compact_scan(1),
        CanonicalSpan::NestedRepeatedKeys { span, .. } if span == nested
    ));
    // A node that is not the document finds the object from where the node
    // starts: printed from its text, it prints what the re-render does.
    for indent in [
        IndentSpec::COMPACT,
        IndentSpec {
            width: 2,
            unit: ' ',
        },
    ] {
        let mut printed = String::new();
        second
            .stream_json(&mut printed, indent, false, JsonConvention::JqCompat)
            .unwrap();
        let mut rerender = String::new();
        stream_json_pretty(
            &mut rerender,
            second.value(),
            0,
            indent.width,
            indent.unit,
            false,
            JsonConvention::JqCompat,
            0,
        )
        .unwrap();
        assert_eq!(printed, rerender, "{indent:?}");
    }
    // A repeat among the first keys is recorded for a scan that reads the record
    // (above), and not for one that does not (#7355).
    assert_eq!(canonical_compact_jq_span_end(early.as_bytes()), None);
    assert!(!is_canonical_compact_jq_span(early.as_bytes()));
    // The scan leaves UTF-8 to its caller, and the cursor declines an
    // object that is not: a key that will not decode needs the walk that
    // compares every key.
    let mut invalid = repeat.clone().into_bytes();
    let at = invalid.windows(7).position(|w| w == b"\"k0005\"").unwrap() + 3;
    invalid[at] = 0xFF;
    assert!(matches!(
        canonical_compact_jq_scan_at_depth(&invalid, 0),
        CanonicalScan::RepeatedKeys { .. }
    ));
    let index = JsonIndex::build(&invalid);
    assert_eq!(
        index.root(&invalid).canonical_compact_scan(0),
        CanonicalSpan::Declined
    );
}

/// #7366: an object printed by [`stream_scanned_repeats`] at a level below
/// the value, which the plan finds nothing to collapse in (a shared hash no
/// two of its keys have, as a bare collision leaves it), is printed by the
/// object arm at that level: members one level further in, `}` at it.
#[test]
fn scanned_repeats_without_a_plan_print_at_their_level_7366() {
    let doc = "{\"a\":1,\"b\":[2,{\"c\":null}],\"d\":{}}";
    let index = JsonIndex::build(doc.as_bytes());
    let root = index.root(doc.as_bytes());
    let StandardJson::Object(fields) = root.value() else {
        panic!("{doc}");
    };
    let shared = [key_hash(b"b")];
    assert!(matches!(
        text_repeat_plan(doc, 0, &shared),
        TextPlan::NoPlan
    ));
    assert!(repeat_plan_from_shared(&fields, &shared, raw_key_hash, None).is_none());
    for (indent, level) in [
        (IndentSpec::COMPACT, 2),
        (
            IndentSpec {
                width: 2,
                unit: ' ',
            },
            2,
        ),
        (
            IndentSpec {
                width: 1,
                unit: '\t',
            },
            3,
        ),
    ] {
        let mut printed = String::new();
        let text = RepeatText {
            level,
            ..RepeatText::whole(doc, 0)
        };
        stream_scanned_repeats(
            &mut printed,
            fields,
            text,
            &shared,
            indent,
            JsonConvention::JqCompat,
        )
        .unwrap();
        let mut rerender = String::new();
        stream_json_pretty(
            &mut rerender,
            root.value(),
            level * indent.width,
            indent.width,
            indent.unit,
            false,
            JsonConvention::JqCompat,
            level,
        )
        .unwrap();
        assert_eq!(printed, rerender, "{indent:?} {level}");
        if indent.width > 0 {
            let close = alloc::format!(
                "\n{}}}",
                indent.unit.to_string().repeat(level * indent.width)
            );
            assert!(printed.ends_with(&close), "{printed:?}");
        }
    }
}

/// #7310: `stream_json` prints an object the scan declined on its keys
/// from a repeat plan built on the scan's own hashes, and that must print
/// what the re-render (`stream_json_pretty`, whose plan takes a key walk of
/// its own) prints, compact and indented. The key alphabet has escaped keys
/// in it, whose scan hash differs from the walk's decoded one: comparing
/// them under the wrong hash would leave a repeat uncollapsed. Seeded wide objects over a key alphabet small enough to repeat
/// often, with values that are themselves canonical or not, nested
/// objects that repeat their own keys, escaped and multi-byte keys, and
/// the odd fault: every outcome of the scan comes up, and each document
/// is held to the re-render whatever the scan said.
#[test]
fn repeated_keys_print_as_the_rerender_does_7310() {
    use rand::{RngExt, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    const KEYS: &[&str] = &[
        "a",
        "b",
        "k0",
        "k1",
        "\\n",
        "\\u0001",
        "\\\"q",
        "\u{e9}",
        "\u{1f600}",
        "x y",
    ];
    // The first `CANONICAL` are jq's own spelling (jq 1.7.1 keeps `1.0`
    // and `1.50` as written); the rest it rewrites, or repeat a key.
    const CANONICAL: usize = 12;
    const VALUES: &[&str] = &[
        "0",
        "-1",
        "1.5",
        "1.0",
        "null",
        "true",
        "\"s\"",
        "\"\u{e9}\\n\"",
        "[]",
        "{}",
        "[1,2]",
        "{\"b\":[{\"c\":null}]}",
        "1e3",
        "\"\\u00e9\"",
        "[1, 2]",
        "{\"a\":1,\"a\":2}",
    ];

    // A key comes from the small alphabet a quarter of the time, among the first
    // `PAIRWISE_SPAN_SCAN_LIMIT` too, where a repeat is the pairwise tier's (#7355), and a
    // root object may be as narrow as two keys. A
    // value is a fault (`VALUES`' non-canonical tail) only in a `dirty`
    // document, so that most documents get as far as the closing brace.
    fn object(rng: &mut ChaCha8Rng, depth: usize, dirty: bool, out: &mut String) {
        let fields = if depth == 0 {
            rng.random_range(2..60)
        } else {
            rng.random_range(0..24)
        };
        out.push('{');
        for i in 0..fields {
            if i > 0 {
                out.push(',');
            }
            if rng.random_range(0..4) > 0 {
                out.push_str(&format!("\"d{i}\":"));
            } else {
                out.push_str(&format!("\"{}\":", KEYS[rng.random_range(0..KEYS.len())]));
            }
            if depth < 2 && rng.random_range(0..8) == 0 {
                object(rng, depth + 1, dirty, out);
            } else {
                let values = if dirty { VALUES.len() } else { CANONICAL };
                out.push_str(VALUES[rng.random_range(0..values)]);
            }
        }
        out.push('}');
    }

    let indents = [
        IndentSpec::COMPACT,
        IndentSpec {
            width: 2,
            unit: ' ',
        },
        IndentSpec {
            width: 1,
            unit: '\t',
        },
    ];
    let mut rng = ChaCha8Rng::seed_from_u64(7310);
    let mut repeated = 0;
    let mut around = 0;
    let mut from_text = 0;
    for _ in 0..4000 {
        let mut doc = String::new();
        let dirty = rng.random_range(0..4) == 0;
        // The object is the document half the time, and otherwise inside one, so
        // that its repeat is a nested object's and printed around (#7366): after a wide
        // run of canonical values, in an object, or beside a second object of its own.
        // #7346: or it is an array's second element, scanned on its own, so that the
        // value printed starts past the document's first byte.
        let mut second = false;
        match rng.random_range(0..7) {
            0..=2 => object(&mut rng, 0, dirty, &mut doc),
            3 => {
                doc.push_str("[0,\"\u{e9}\",{\"x\":[1,{}]},");
                object(&mut rng, 0, dirty, &mut doc);
                doc.push_str(",[[]]]");
            }
            4 => {
                doc.push_str("{\"data\":");
                object(&mut rng, 0, dirty, &mut doc);
                doc.push_str(",\"n\":1.0}");
            }
            5 => {
                doc.push('[');
                object(&mut rng, 0, dirty, &mut doc);
                doc.push(',');
                object(&mut rng, 1, dirty, &mut doc);
                doc.push(']');
            }
            _ => {
                doc.push_str("[1,");
                object(&mut rng, 0, dirty, &mut doc);
                doc.push(']');
                second = true;
            }
        }
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let root = if second {
            root.first_child().unwrap().next_sibling().unwrap()
        } else {
            root
        };
        match root.canonical_compact_scan(0) {
            CanonicalSpan::RepeatedKeys {
                start,
                span,
                shared,
            } => {
                repeated += 1;
                // #7346: and is written from its text when its plan keeps
                // spans (unless more than half the fields have a step).
                let StandardJson::Object(fields) = root.value() else {
                    panic!("not an object"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
                };
                let mut plan = text_repeat_plan(span, start, &shared).plan();
                // #7350: the plan found from the text is the fields'
                // walk's, field by field, unless it was too dense to keep,
                // and the walk that records spans finds the same spans.
                let walked = repeat_plan_from_shared(&fields, &shared, raw_key_hash, None);
                match (plan.as_mut(), walked) {
                    (Some(plan), Some(walked)) => {
                        assert_eq!(
                            text_plan_fates(plan, &fields),
                            walked_plan_fates(walked, &fields),
                            "{doc}"
                        );
                        let spanned = repeat_plan_from_shared(
                            &fields,
                            &shared,
                            raw_key_hash,
                            Some(JsonCursor::text_position),
                        )
                        .unwrap();
                        assert_eq!(spanned.spans(), plan.spans(), "{doc}");
                    }
                    (Some(_), None) => panic!("only the text found a plan: {doc}"), // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7350 test exists to make"
                    // Too dense to keep spans is the one reason to have
                    // no plan from the text when the walk finds one.
                    #[rustfmt::skip]
                    (None, walked) => assert!(walked.into_iter().all(|w| fates_are_dense(&walked_plan_fates(w, &fields))), "{doc}"), // patchcov: coverage tolerate-line reason="the sweep's objects are never dense or a bare collision; dense_repeats_print_by_the_walk_7346 and scanned_repeats_without_a_plan_print_at_their_level_7366 cover both (#7350)"
                }
                from_text += usize::from(
                    plan.is_some_and(|plan| planned_pieces(&plan, span, start).is_some()),
                );
            }
            CanonicalSpan::NestedRepeatedKeys { .. } => around += 1,
            _ => {}
        }
        for indent in indents {
            let mut gate = String::new();
            let gate = root
                .stream_json(&mut gate, indent, false, JsonConvention::JqCompat)
                .map(|()| gate);
            let mut rerender = String::new();
            let rerender = stream_json_pretty(
                &mut rerender,
                root.value(),
                0,
                indent.width,
                indent.unit,
                false,
                JsonConvention::JqCompat,
                0,
            )
            .map(|()| rerender);
            assert_eq!(gate.ok(), rerender.ok(), "{indent:?} {doc}");
        }
    }
    // The sweep has to reach the new branch often enough to mean anything.
    assert!(repeated > 100, "only {repeated} documents declined on keys");
    assert!(
        around > 100,
        "only {around} documents printed around an object"
    );
    assert!(
        from_text > 100,
        "only {from_text} documents printed from text"
    );
}

/// What a repeat plan makes of each of an object's fields, in order:
/// `None` for a field written as it stands, `Some(None)` for one dropped,
/// and `Some(Some(at))` for one written with the value that starts at byte
/// `at` of the document (#7350).
type Fates = Vec<Option<Option<usize>>>;

/// How many fields `fields` has.
fn field_count<W: AsRef<[u64]> + Clone>(fields: &JsonFields<'_, W>) -> usize {
    core::iter::successors(Some(*fields), |f| f.uncons().map(|(_, rest)| rest)).count() - 1
}

/// Whether a plan with these fates gives up its spans ([`StepSpan::dense`]):
/// during the walk, at some step, or at its end.
fn fates_are_dense(fates: &Fates) -> bool {
    let mut steps = 0usize;
    for (at, fate) in fates.iter().enumerate() {
        if fate.is_some() {
            steps += 1;
            if StepSpan::dense(steps, at + 1, false) {
                return true;
            }
        }
    }
    StepSpan::dense(steps, fates.len(), true)
}

/// [`Fates`] of the plan [`text_repeat_plan`] found for `fields`.
fn text_plan_fates<W: AsRef<[u64]> + Clone>(
    plan: &mut RepeatPlan<usize>,
    fields: &JsonFields<'_, W>,
) -> Fates {
    (0..field_count(fields))
        .map(|at| match plan.fate(at) {
            FieldFate::Unchanged => None,
            FieldFate::Dropped => Some(None),
            FieldFate::Value(value) => Some(Some(value)),
        })
        .collect()
}

/// [`Fates`] of the plan the fields' walk found for `fields`
/// ([`repeat_plan_from_shared`]).
fn walked_plan_fates<W: AsRef<[u64]> + Clone>(
    mut plan: RepeatPlan<JsonCursor<'_, W>>,
    fields: &JsonFields<'_, W>,
) -> Fates {
    (0..field_count(fields))
        .map(|at| match plan.fate(at) {
            FieldFate::Unchanged => None,
            FieldFate::Dropped => Some(None),
            FieldFate::Value(cursor) => Some(Some(cursor.text_position().unwrap())),
        })
        .collect()
}

/// #7350: [`text_repeat_plan`] cuts a certified object's members with a
/// byte loop, so a member whose value hides a `,`, `}`, `]`, `"` or `:`
/// inside a string or a nested container must still be one member, and an
/// escaped key must be compared under the scan's raw hash and grouped by
/// its raw spelling. Each object here is certified and declined on its
/// keys, at the root and one level in, and its text plan is the fields'
/// walk's, field by field, with each step's three positions where the
/// index puts them. Text that is not a certified object has no plan.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // JSON text, not a format string.
fn text_repeat_plan_cuts_members_as_the_walk_does_7350() {
    let head = (0..40)
        .map(|i| format!("\"k{i:04}\":{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let tails = [
        r#""a":"x,}\":{","b":1,"a":2"#,
        r#""a\n":[1,{"a\n":"]"}],"a":{},"a\n":"\\""#,
        r#""\u0000":null,"é":"é","\u0000":[[],[[]]],"é":true"#,
        r#""k0003":{"k0003":{"x":[",",{"}":"{"}]}},"z":[],"k0003":-1.5"#,
    ]
    .map(String::from);
    // Strings, of a key and of a value, long enough to cross several
    // 64-byte blocks, full of commas and escaped quotes, with an escape at
    // every offset against a block's end.
    let long = (0..64).map(|pad| {
        let text = format!("{}{}", "p".repeat(pad), r#",\"x\\"#.repeat(40));
        format!(r#""{text}":1,"a":"{text}","{text}":[2],"a":3"#)
    });
    for tail in tails.into_iter().chain(long) {
        for nested in [false, true] {
            let object = format!("{{{head},{tail}}}");
            let doc = if nested {
                format!("[1,{object}]")
            } else {
                object.clone()
            };
            let index = JsonIndex::build(doc.as_bytes());
            let mut root = index.root(doc.as_bytes());
            if nested {
                root = root.first_child().unwrap().next_sibling().unwrap();
            }
            let CanonicalSpan::RepeatedKeys {
                start,
                span,
                shared,
            } = root.canonical_compact_scan(0)
            else {
                panic!("the scan declines on the keys alone: {doc}"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7350 test exists to make"
            };
            assert_eq!((start, span), (usize::from(nested) * 3, object.as_str()));
            let StandardJson::Object(fields) = root.value() else {
                panic!("an object"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7350 test exists to make"
            };
            let mut plan = text_repeat_plan(span, start, &shared).plan().expect(&doc);
            let walked = repeat_plan_from_shared(&fields, &shared, raw_key_hash, None).unwrap();
            assert_eq!(
                text_plan_fates(&mut plan, &fields),
                walked_plan_fates(walked, &fields),
                "{doc}"
            );
            // Each step's key, value and next key, from the index.
            let mut want = Vec::new();
            let mut walk = fields;
            let mut stepped = false;
            while let Some((key, key_cursor, rest)) = walk.uncons_key() {
                let key_at = key_cursor.text_position().unwrap();
                if core::mem::take(&mut stepped) {
                    let last: &mut StepSpan = want.last_mut().unwrap();
                    last.next = key_at;
                }
                if raw_key_hash(&key).is_some_and(|h| shared.binary_search(&h).is_ok()) {
                    let (field, _) = walk.uncons().unwrap();
                    want.push(StepSpan {
                        key: key_at,
                        value: field.value_cursor().text_position().unwrap(),
                        next: StepSpan::LAST,
                    });
                    stepped = true;
                }
                walk = rest;
            }
            assert_eq!(plan.spans(), want.as_slice(), "{doc}");
            let cuts = [&span[1..], &span[..span.len() - 1], &span[..span.len() - 2]];
            for cut in cuts {
                assert!(
                    text_repeat_plan(cut, start, &shared).plan().is_none(),
                    "{cut}"
                );
            }
            // Without the shared hashes nothing is compared, so nothing repeats.
            assert!(text_repeat_plan(span, start, &[]).plan().is_none(), "{doc}");
        }
    }
    // Ten keys that occur once, so that two `a`s are not dense and only
    // the fault can leave the plan out.
    let pad = (0..10)
        .map(|i| format!("\"u{i}\":{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let shared = [key_hash(b"a")];
    let well_formed = format!("{{{pad},\"a\":1,\"a\":2}}");
    assert!(text_repeat_plan(&well_formed, 0, &shared).plan().is_some());
    for fault in [
        "\"a\"",
        "\"a\":",
        "\"a\":1,",
        "\"a\":1],\"a\":2",
        "\"a\":1:\"b\":2,\"a\":3",
        "\"a\":1\"b\",\"a\":2",
        "\"a\":1{},\"a\":2",
        "\"a\":[1,\"a\":2",
        "\"a\":\"1,\"a\":2",
        "\"a\":1,\"a\":2,1",
        "a:1,\"a\":2",
        "\"a\":\"x\u{1}y\",\"a\":2",
        "\"a\":,\"a\":2",
    ] {
        let text = format!("{{{pad},{fault}}}");
        assert!(
            text_repeat_plan(&text, 0, &shared).plan().is_none(),
            "{text}"
        );
    }
    // A number that runs past the reading budget is handed over, not cut
    // at the budget's edge.
    let long = format!("{{{pad},\"a\":{},\"a\":2}}", "1".repeat(40_000));
    assert!(matches!(
        text_repeat_plan(&long, 0, &shared),
        TextPlan::Walk
    ));
    for text in ["{}", "[]", "{\"a\":1,\"a\":2}"] {
        assert!(
            text_repeat_plan(text, 0, &shared).plan().is_none(),
            "{text}"
        );
    }
}

/// #7350: an object whose members average more than
/// [`TEXT_WALK_MEMBER_BYTES`] has no text plan, and is printed from its
/// text by the fields' walk's plan, which records where each step lies
/// (#7346): the same spans the text walk finds for short members. Either
/// way it prints what the re-render prints.
#[test]
fn long_members_take_the_fields_walk_7350() {
    // Few members, long enough that no 64-member average is ever taken:
    // the budget hands them over all the same.
    for (keys, len) in [
        (200, 2000),
        (200, 400),
        (200, 100),
        (3, 100_000),
        (30, 2000),
    ] {
        let mut fields: Vec<String> = (0..keys)
            .map(|i| format!("\"k{i}\":\"{}{i}\"", "x".repeat(len)))
            .collect();
        fields.push(format!("\"k0\":[{}]", "1,".repeat(len / 2) + "1"));
        let doc = format!("{{{}}}", fields.join(","));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let CanonicalSpan::RepeatedKeys {
            start,
            span,
            shared,
        } = root.canonical_compact_scan(0)
        else {
            panic!("the scan declines on the keys alone"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7350 test exists to make"
        };
        let StandardJson::Object(fields) = root.value() else {
            panic!("an object"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7350 test exists to make"
        };
        let walked = repeat_plan_from_shared(
            &fields,
            &shared,
            raw_key_hash,
            Some(JsonCursor::text_position),
        )
        .unwrap();
        let text = text_repeat_plan(span, start, &shared).plan();
        assert_eq!(text.is_none(), len > TEXT_WALK_MEMBER_BYTES, "{len}");
        if let Some(text) = text {
            assert_eq!(text.spans(), walked.spans());
        }
        assert!(walked.spanned_steps().is_some());
        for indent in [
            IndentSpec::COMPACT,
            IndentSpec {
                width: 2,
                unit: ' ',
            },
        ] {
            let mut printed = String::new();
            root.stream_json(&mut printed, indent, false, JsonConvention::JqCompat)
                .unwrap();
            let mut rerender = String::new();
            stream_json_pretty(
                &mut rerender,
                root.value(),
                0,
                indent.width,
                indent.unit,
                false,
                JsonConvention::JqCompat,
                0,
            )
            .unwrap();
            assert_eq!(printed, rerender, "{len}");
        }
    }
}

/// #7350: [`string_special`]'s word-at-a-time search finds what a
/// byte-at-a-time one does, from every start, over seeded text dense and
/// sparse in quotes, backslashes, control bytes and bytes one bit away from
/// them.
#[test]
fn string_special_matches_the_byte_search_7350() {
    use rand::{RngExt, SeedableRng};
    use rand_chacha::ChaCha8Rng;
    const BYTES: &[u8] = b"\"\\x#]\x22\x5d\x5c\xa2\xdc\x23\x5e\x00\x1f\x20\xff";
    let mut rng = ChaCha8Rng::seed_from_u64(7350);
    for len in 0..80 {
        for _ in 0..20 {
            let sparse = rng.random_range(0..2) == 0;
            let text: Vec<u8> = (0..len)
                .map(|_| {
                    if sparse && rng.random_range(0..12) > 0 {
                        b'x'
                    } else {
                        BYTES[rng.random_range(0..BYTES.len())]
                    }
                })
                .collect();
            for from in 0..=len + 1 {
                let want = text
                    .get(from..)
                    .and_then(|rest| {
                        rest.iter()
                            .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
                    })
                    .map(|at| from + at);
                assert_eq!(string_special(&text, from), want, "{text:?} {from}");
            }
        }
    }
}

/// [`cut_planned_text`]'s pieces, collected (#7346).
fn planned_pieces<'s>(
    plan: &RepeatPlan<usize>,
    span: &'s str,
    start: usize,
) -> Option<Vec<PlannedPiece<'s>>> {
    let mut pieces = Vec::new();
    cut_planned_text(plan, |v| Some(*v), span, start, &mut |piece| {
        pieces.push(piece);
        Ok(())
    })?
    .expect("collecting pieces does not fail");
    Some(pieces)
}

/// #7346: a root object the scan declined only on its keys is cut into
/// the runs its plan leaves alone and its planned fields, each a slice of
/// its text, and printed from them: compact, and indented from the
/// members' level, the repeated key in its first place with its last
/// value. A plan whose spans are not where the object's members are (here,
/// the wrong start) cuts nothing, and `stream_scanned_repeats` then writes
/// nothing and leaves the object to the walk.
#[test]
fn repeated_keys_print_from_their_text_7346() {
    let doc = String::from_utf8(wide_canonical_object(40, Some((3, 30)))).unwrap();
    let doc = doc.replacen(":30,", ":[30,{\"v\":[]}],", 1);
    let index = JsonIndex::build(doc.as_bytes());
    let root = index.root(doc.as_bytes());
    let CanonicalSpan::RepeatedKeys {
        start,
        span,
        shared,
    } = root.canonical_compact_scan(0)
    else {
        panic!("the scan declines on the keys alone"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
    };
    assert_eq!((start, span), (0, doc.as_str()));
    let StandardJson::Object(fields) = root.value() else {
        panic!("an object"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
    };
    let plan = text_repeat_plan(span, start, &shared).plan().unwrap();
    let run = |from: usize, to: usize| {
        (from..to)
            .map(|i| format!("\"k{i:04}\":{i}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let (head, middle, tail) = (run(0, 3), run(4, 30), run(31, 40));
    assert_eq!(
        planned_pieces(&plan, span, 0),
        Some(vec![
            PlannedPiece::Open,
            PlannedPiece::Run(&head),
            PlannedPiece::Field {
                key: "\"k0003\"",
                value: "[30,{\"v\":[]}]",
            },
            PlannedPiece::Run(&middle),
            PlannedPiece::Run(&tail),
            PlannedPiece::Close,
        ])
    );
    assert_eq!(planned_pieces(&plan, span, 1), None);
    assert_eq!(planned_pieces(&plan, &span[1..], 0), None);
    for indent in [
        IndentSpec::COMPACT,
        IndentSpec {
            width: 2,
            unit: ' ',
        },
    ] {
        // A misplaced span is written by the plan's walk instead, as the
        // object arm writes it.
        let mut walked = String::new();
        let text = RepeatText::whole(span, 1);
        stream_scanned_repeats(
            &mut walked,
            fields,
            text,
            &shared,
            indent,
            JsonConvention::JqCompat,
        )
        .unwrap();
        let mut rerender = String::new();
        stream_json_pretty(
            &mut rerender,
            root.value(),
            0,
            indent.width,
            indent.unit,
            false,
            JsonConvention::JqCompat,
            0,
        )
        .unwrap();
        assert_eq!(walked, rerender);
    }

    let print = |indent| {
        let mut out = String::new();
        root.stream_json(&mut out, indent, false, JsonConvention::JqCompat)
            .unwrap();
        out
    };
    assert_eq!(
        print(IndentSpec::COMPACT),
        format!("{{{head},\"k0003\":[30,{{\"v\":[]}}],{middle},{tail}}}")
    );
    let pretty = print(IndentSpec {
        width: 2,
        unit: ' ',
    });
    let lines = pretty.lines().collect::<Vec<_>>();
    // 39 fields, the braces, and five more lines for the nested value.
    assert_eq!(lines.len(), 39 + 2 + 5);
    assert_eq!(&lines[..3], ["{", "  \"k0000\": 0,", "  \"k0001\": 1,"]);
    assert_eq!(
        &lines[4..11],
        [
            "  \"k0003\": [",
            "    30,",
            "    {",
            "      \"v\": []",
            "    }",
            "  ],",
            "  \"k0004\": 4,",
        ]
    );
    assert_eq!(&lines[lines.len() - 2..], ["  \"k0039\": 39", "}"]);
}

/// #7346: a writer that fails part-way stops the text print with its
/// error, where the cut stopped, rather than reading as a misplaced span
/// (which would send the object to the walk and print it a second time).
#[test]
fn a_failing_writer_stops_the_text_print_7346() {
    /// Fails once it has been given `budget` bytes.
    struct Failing(usize);
    impl core::fmt::Write for Failing {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            self.0 = self.0.checked_sub(s.len()).ok_or(core::fmt::Error)?;
            Ok(())
        }
    }
    // Several chunks long, so that the writer fails part-way through the
    // cut: [`ChunkedWrite`] passes the first chunk on, then fails the next.
    let doc = String::from_utf8(wide_canonical_object(20_000, Some((3, 19_990)))).unwrap();
    assert!(doc.len() > 3 * CHUNKED_WRITE_BYTES);
    let index = JsonIndex::build(doc.as_bytes());
    let root = index.root(doc.as_bytes());
    let CanonicalSpan::RepeatedKeys {
        start,
        span,
        shared,
    } = root.canonical_compact_scan(0)
    else {
        panic!("the scan declines on the keys alone"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
    };
    let StandardJson::Object(fields) = root.value() else {
        panic!("an object"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
    };
    let plan = text_repeat_plan(span, start, &shared).plan().unwrap();
    // The cut stops at the planned field and answers the writer's error.
    let mut seen = Vec::new();
    let cut = cut_planned_text(&plan, |v| Some(*v), span, start, &mut |piece| {
        seen.push(piece);
        match piece {
            PlannedPiece::Field { .. } => Err(core::fmt::Error),
            _ => Ok(()),
        }
    });
    assert_eq!(cut, Some(Err(core::fmt::Error)));
    assert!(matches!(seen.last(), Some(PlannedPiece::Field { .. })));
    assert_eq!(seen.len(), 3, "the brace, the first run and the field");
    for indent in [
        IndentSpec::COMPACT,
        IndentSpec {
            width: 2,
            unit: ' ',
        },
    ] {
        let failed = stream_scanned_repeats(
            &mut Failing(CHUNKED_WRITE_BYTES + CHUNKED_WRITE_BYTES / 2),
            fields,
            RepeatText::whole(span, start),
            &shared,
            indent,
            JsonConvention::JqCompat,
        );
        assert!(matches!(failed, Err(StreamFailure::Fmt)), "{indent:?}");
    }
}

/// #7346: a plan where more than half the fields have a step keeps no
/// spans (`StepSpan::DENSE_FROM`), so the object is written by the plan's
/// walk, as the re-render writes it; below that share the plan keeps them,
/// and the object is printed from its text.
#[test]
fn dense_repeats_print_by_the_walk_7346() {
    let plan_of = |doc: &str, want_spans: bool| {
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let CanonicalSpan::RepeatedKeys {
            start,
            span,
            shared,
        } = root.canonical_compact_scan(0)
        else {
            panic!("the scan declines on the keys alone"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
        };
        let StandardJson::Object(fields) = root.value() else {
            panic!("an object"); // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7346 test exists to make"
        };
        assert!(repeat_plan_from_shared(&fields, &shared, raw_key_hash, None).is_some());
        // The walk that records spans gives them up on the same objects.
        let spanned = repeat_plan_from_shared(
            &fields,
            &shared,
            raw_key_hash,
            Some(JsonCursor::text_position),
        )
        .unwrap();
        assert_eq!(
            spanned.spanned_steps().is_some(),
            want_spans,
            "{}",
            doc.len()
        );
        let walked = repeat_plan_from_shared(&fields, &shared, raw_key_hash, None).unwrap();
        assert_eq!(
            fates_are_dense(&walked_plan_fates(walked, &fields)),
            !want_spans,
            "{}",
            doc.len()
        );
        // #7350: a dense object says so, so the walk does not record spans.
        match text_repeat_plan(span, start, &shared) {
            TextPlan::Plan(plan) => {
                assert!(want_spans, "{}", doc.len());
                assert_eq!(plan.spans(), spanned.spans());
            }
            TextPlan::Dense => assert!(!want_spans, "{}", doc.len()),
            TextPlan::NoPlan | TextPlan::Walk => panic!("{}", doc.len()), // patchcov: coverage tolerate-line reason="the failure message for the assertion this #7350 test exists to make"
        }
        for indent in [
            IndentSpec::COMPACT,
            IndentSpec {
                width: 2,
                unit: ' ',
            },
        ] {
            let mut printed = String::new();
            root.stream_json(&mut printed, indent, false, JsonConvention::JqCompat)
                .unwrap();
            let mut rerender = String::new();
            stream_json_pretty(
                &mut rerender,
                root.value(),
                0,
                indent.width,
                indent.unit,
                false,
                JsonConvention::JqCompat,
                0,
            )
            .unwrap();
            assert_eq!(printed, rerender);
        }
    };
    // `unique` keys, `repeats` fields of one key, then `after` more keys.
    let object = |unique: usize, repeats: usize, after: usize| {
        let mut fields: Vec<String> = (0..unique).map(|i| format!("\"u{i}\":{i}")).collect();
        fields.extend((0..repeats).map(|i| format!("\"x\":{i}")));
        fields.extend((0..after).map(|i| format!("\"v{i}\":{i}")));
        format!("{{{}}}", fields.join(","))
    };
    let floor = StepSpan::DENSE_FROM;
    // Over half the fields: given up during the walk once past the floor,
    // and at its end under it.
    plan_of(&object(20, floor + 10, 0), false);
    plan_of(&object(20, 3000, 0), false);
    // Under half: spans, past the floor and under it.
    plan_of(&object(floor + 20, floor + 10, 0), true);
    plan_of(&object(600, 500, 0), true);
    // Repeats clustered in the first fields, under the floor, of an object
    // they are a small share of: the walk's running share is past half
    // while it is among them, and the spans are kept.
    plan_of(&object(20, 3000, 30_000), true);
}

/// #7346: the compact text print passes each long run on in one write,
/// where gathering it would hold most of the object (100 MB more at the
/// peak of `-c .` over the 100 MB `wide` object, before #7356 let a long
/// write through [`ChunkedWrite`]); the indented one is passed on a chunk at
/// a time.
/// The last key repeats the first, so one run holds nearly all of it.
#[test]
fn repeated_keys_text_print_write_sizes_7346() {
    /// Every write's length, and the text.
    #[derive(Default)]
    struct Writes(Vec<usize>, String);
    impl core::fmt::Write for Writes {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            self.0.push(s.len());
            self.1.push_str(s);
            Ok(())
        }
    }
    let keys = 20_000;
    let doc = String::from_utf8(wide_canonical_object(keys, Some((0, keys - 1)))).unwrap();
    assert!(doc.len() > 2 * CHUNKED_WRITE_BYTES);
    let index = JsonIndex::build(doc.as_bytes());
    let root = index.root(doc.as_bytes());
    assert!(matches!(
        root.canonical_compact_scan(0),
        CanonicalSpan::RepeatedKeys { .. }
    ));
    let mut compact = Writes::default();
    root.stream_json(
        &mut compact,
        IndentSpec::COMPACT,
        false,
        JsonConvention::JqCompat,
    )
    .unwrap();
    assert_eq!(
        compact.1,
        wide_object_expectation(keys, Some((0, keys - 1)))
    );
    assert!(
        compact.0[0] < CHUNKED_WRITE_BYTES,
        "the brace and the planned first field go on before the run, not with it"
    );
    assert!(compact.0.iter().any(|&n| n > 2 * CHUNKED_WRITE_BYTES));
    let mut pretty = Writes::default();
    let two = IndentSpec {
        width: 2,
        unit: ' ',
    };
    root.stream_json(&mut pretty, two, false, JsonConvention::JqCompat)
        .unwrap();
    assert!(pretty.0.len() > 2);
    assert!(pretty.0.iter().all(|&n| n < 2 * CHUNKED_WRITE_BYTES));

    // #7366's nested object is written from its text too, with the text
    // around it, where the walk would have buffered the whole value for
    // one write.
    let nested = format!("[0,{{\"a\":{doc}}},[1]]");
    let index = JsonIndex::build(nested.as_bytes());
    let root = index.root(nested.as_bytes());
    assert!(matches!(
        root.canonical_compact_scan(0),
        CanonicalSpan::NestedRepeatedKeys { .. }
    ));
    for indent in [IndentSpec::COMPACT, two] {
        let mut printed = Writes::default();
        root.stream_json(&mut printed, indent, false, JsonConvention::JqCompat)
            .unwrap();
        let mut rerender = String::new();
        stream_json_pretty(
            &mut rerender,
            root.value(),
            0,
            indent.width,
            indent.unit,
            false,
            JsonConvention::JqCompat,
            0,
        )
        .unwrap();
        assert_eq!(printed.1, rerender, "{indent:?}");
        assert!(printed.0.len() > 2, "{indent:?}: {:?}", printed.0.len());
        assert_eq!(
            printed.0.iter().any(|&n| n > 2 * CHUNKED_WRITE_BYTES),
            indent.is_compact(),
            "{indent:?}: only `-c` has a run of more than a chunk"
        );
    }
}

/// Same load-bearing direction as the corpus test above --
/// `is_canonical_compact_jq_span(doc) == true ==>` `doc` round-trips
/// through the re-render unchanged -- swept over multi-byte-UTF-8-and-
/// edge-byte documents a seeded generator builds, rather than a
/// hand-picked list (the fuzz-alphabet rule in the testing skill: a fuzzer
/// that only ever emits ASCII cannot find a bug in a UTF-8-aware
/// checker). One direction only, not the full biconditional the
/// corpus test above checks where it can afford to: the generator
/// deliberately includes a raw (unescaped) control byte among its
/// ingredients, which can trip the same pre-existing, unrelated
/// `render_compact_jq_by_rerender` gap that function's own doc
/// comment describes (a document `is_canonical_compact_jq_span`
/// correctly declines can still, by that gap, "round-trip" through
/// the renderer's own leniency) -- asserting the converse here would
/// make this test fail on a bug this change neither introduces nor
/// is responsible for fixing.
///
/// Two properties, asserted separately because they are not the same
/// claim (#2608 follow-up). The predicate's round-trip direction is
/// conditioned on the document being valid UTF-8, since the scan now
/// certifies "canonical *given* valid UTF-8" and leaves the rest to the
/// gate's own `from_utf8`. The gate's own output-equals-the-re-render
/// property is asserted for *every* generated document, valid UTF-8 or
/// not -- that is the property the echo actually has to have, it
/// subsumes the first, and the generator's raw-byte ingredients cover
/// every family `from_utf8` rejects (bare continuation, truncated lead,
/// overlong, UTF-8-encoded surrogate, past U+10FFFF, `0xFF`). It is
/// also what drives the branch's `debug_assert_eq!` that the scan and
/// `text_range` agree on where the value ends.
// See the corpus test's identical `#[allow]` just above for why:
// the individual-byte-literal arrays are the deliberate, safe
// choice here, not something clippy's suggested `b"..."` literal
// should replace.
#[test]
#[allow(clippy::byte_char_slices)]
fn is_canonical_compact_jq_span_fuzz_2608() {
    use rand::{RngExt, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    // Ingredients a generated string's content is assembled from --
    // deliberately mixing plain ASCII, multi-byte UTF-8 (2/3/4-byte
    // sequences), every canonical escape spelling, and every
    // non-canonical one this function's own doc comment calls out.
    // Every ingredient is `&[u8]` (not `&str`) built from explicit
    // byte literals for the escape sequences -- #2608 review: an
    // earlier draft used `&str` raw-string literals containing
    // backslash-escape *text* and several came out wrong in ways
    // that were not obvious to spot by eye (see
    // `json_string_token`'s own doc comment above, same lesson).
    const STRING_INGREDIENTS: &[&[u8]] = &[
        b"abcXYZ019 !#$%&()*+-.:;<=>?@[]^_`{|}~",
        "日本語".as_bytes(), // 3-byte sequences
        "café".as_bytes(),   // 2-byte (é)
        "🎉🎊".as_bytes(),   // 4-byte sequences
        "Ω∑".as_bytes(),     // more 2/3-byte mixes
        &[b'\\', b't'],      // canonical short escape
        &[b'\\', b'n'],
        &[b'\\', b'r'],
        &[b'\\', b'b'],
        &[b'\\', b'f'],
        &[b'\\', b'"'],
        &[b'\\', b'\\'],
        &[b'\\', b'u', b'0', b'0', b'0', b'0'], // canonical \u00xx (no short form)
        &[b'\\', b'u', b'0', b'0', b'0', b'7'],
        &[b'\\', b'u', b'0', b'0', b'0', b'b'],
        &[b'\\', b'u', b'0', b'0', b'1', b'f'],
        &[b'\\', b'u', b'0', b'0', b'7', b'f'],
        &[b'\\', b'/'],                         // non-canonical: solidus escape
        &[b'\\', b'u', b'0', b'0', b'4', b'1'], // non-canonical: should be raw 'A'
        &[b'\\', b'u', b'0', b'0', b'0', b'8'], // non-canonical: has short form \b
        &[b'\\', b'u', b'D', b'8', b'0', b'0'], // non-canonical: lone surrogate
        &[b'\\', b'u', b'0', b'0', b'1', b'B'], // non-canonical: uppercase hex
        &[0x01],                                // raw unescaped control byte
        &[0x7f],                                // raw unescaped DEL byte
    ];

    // Raw (possibly invalid-UTF-8) byte-level ingredients, appended
    // directly rather than through a `&str`.
    // Every family `core::str::from_utf8` rejects, since #2608's scanner
    // no longer decodes sequences itself and the gate's single
    // `from_utf8` is now the only thing standing between an
    // invalid-UTF-8 span and a verbatim echo.
    const RAW_BYTE_INGREDIENTS: &[&[u8]] = &[
        &[0x80],                   // bare continuation byte
        &[0xC2],                   // truncated 2-byte lead
        &[0xE0, 0xA0],             // truncated 3-byte lead
        &[0xFF],                   // never legal anywhere in UTF-8
        &[0xE0, 0x80],             // overlong 3-byte prefix
        &[0xC0, 0xAF],             // overlong encoding of `/`
        &[0xED, 0xA0, 0x80],       // UTF-8-encoded lone surrogate (D800)
        &[0xF5, 0x80, 0x80, 0x80], // past U+10FFFF
    ];

    /// How many of `STRING_INGREDIENTS`'s entries, from the front,
    /// are canonical string *content* -- the list above is ordered
    /// canonical-first on purpose, and the sweep below pins that
    /// boundary rather than trusting it. `gen_canonical_string` draws
    /// from this prefix so that a wide object can actually certify.
    const CANONICAL_STRINGS: usize = 17;

    /// The same, for `NUMBER_INGREDIENTS` below.
    const CANONICAL_NUMBERS: usize = 11;

    const NUMBER_INGREDIENTS: &[&str] = &[
        "0", "1", "-1", "42", "-7", "1.0", "0.10", "-0", "12.345", "9.999", "1000", "1e2", "1E5",
        "007", "+7", "1.", "01.5", "-",
    ];

    fn gen_string_content(rng: &mut ChaCha8Rng, out: &mut Vec<u8>) {
        let picks = rng.random_range(0..4);
        for _ in 0..picks {
            if rng.random_bool(0.15) {
                let raw = RAW_BYTE_INGREDIENTS[rng.random_range(0..RAW_BYTE_INGREDIENTS.len())];
                out.extend_from_slice(raw);
            } else {
                let s = STRING_INGREDIENTS[rng.random_range(0..STRING_INGREDIENTS.len())];
                out.extend_from_slice(s);
            }
        }
    }

    fn gen_string(rng: &mut ChaCha8Rng, out: &mut Vec<u8>) {
        out.push(b'"');
        gen_string_content(rng, out);
        out.push(b'"');
    }

    fn gen_number(rng: &mut ChaCha8Rng, out: &mut Vec<u8>) {
        let n = NUMBER_INGREDIENTS[rng.random_range(0..NUMBER_INGREDIENTS.len())];
        out.extend_from_slice(n.as_bytes());
    }

    /// `wide` counts the objects this call tree drew wider than
    /// `PAIRWISE_SPAN_SCAN_LIMIT`, so the sweep below can assert it
    /// actually reached `scan_canonical_object`'s table tier instead
    /// of taking it on trust (the testing skill: a fuzz route's weight is
    /// part of the claim).
    fn gen_value(rng: &mut ChaCha8Rng, depth: u32, out: &mut Vec<u8>, wide: &mut usize) {
        if depth == 0 || rng.random_bool(0.35) {
            match rng.random_range(0..6) {
                0 => gen_string(rng, out),
                1 => gen_number(rng, out),
                2 => out.extend_from_slice(b"true"),
                3 => out.extend_from_slice(b"false"),
                4 => out.extend_from_slice(b"null"),
                _ => gen_string(rng, out),
            }
            return;
        }
        if rng.random_bool(0.5) {
            gen_object(rng, depth, out, wide);
        } else {
            gen_array(rng, depth, out, wide);
        }
    }

    fn gen_array(rng: &mut ChaCha8Rng, depth: u32, out: &mut Vec<u8>, wide: &mut usize) {
        out.push(b'[');
        let n = rng.random_range(0..4);
        for i in 0..n {
            if i > 0 {
                out.push(b',');
            }
            gen_value(rng, depth - 1, out, wide);
        }
        out.push(b']');
    }

    /// One canonical string, drawn from the canonical prefix of
    /// `STRING_INGREDIENTS` and opened with a fixed-width `f000`
    /// stamp so that two calls with different `stamp`s are never
    /// byte-equal by accident (#2608 review).
    ///
    /// No ingredient begins with a digit, so the stamp cannot be
    /// absorbed into a neighbour's content and distinct stamps always
    /// give distinct spans. That matters for the keys of a wide
    /// object: a quarter of the draws here are the empty content, so
    /// an unstamped 20-key object would almost always repeat a key
    /// and decline, turning the second-tier *accept* sweep vacuous.
    fn gen_canonical_string(rng: &mut ChaCha8Rng, stamp: usize, out: &mut Vec<u8>) {
        out.push(b'"');
        out.extend_from_slice(format!("f{stamp:03}").as_bytes());
        let picks = rng.random_range(0..4);
        for _ in 0..picks {
            out.extend_from_slice(STRING_INGREDIENTS[rng.random_range(0..CANONICAL_STRINGS)]);
        }
        out.push(b'"');
    }

    /// One canonical scalar value, deliberately never a container:
    /// the point of the wide-object arm below is the key tiers, and
    /// recursing at that width would multiply the document size at
    /// every level of nesting.
    fn gen_canonical_scalar(rng: &mut ChaCha8Rng, out: &mut Vec<u8>) {
        match rng.random_range(0..5) {
            0 => gen_canonical_string(rng, 0, out),
            1 => out.extend_from_slice(b"true"),
            2 => out.extend_from_slice(b"false"),
            3 => out.extend_from_slice(b"null"),
            _ => out.extend_from_slice(
                NUMBER_INGREDIENTS[rng.random_range(0..CANONICAL_NUMBERS)].as_bytes(),
            ),
        }
    }

    fn gen_object(rng: &mut ChaCha8Rng, depth: u32, out: &mut Vec<u8>, wide: &mut usize) {
        out.push(b'{');
        // Mostly narrow, but one object in seven is wider than
        // `PAIRWISE_SPAN_SCAN_LIMIT` (#2608 review). Without this the
        // generator never left `scan_canonical_object`'s pairwise
        // tier, so neither the `KeyHashes` seeding nor the table tier
        // -- nor a duplicate straddling the boundary, which the
        // `dup_key` draw below now reaches on its own -- was ever
        // swept here. Kept rare, and drawn just past the limit rather
        // than far past it, because the document grows multiplicatively
        // with the width at every level of nesting.
        let widened = rng.random_bool(0.15);
        if widened {
            *wide += 1;
        }
        let n = if widened {
            rng.random_range(17..24)
        } else {
            rng.random_range(0..4)
        };
        // **Width alone does not reach the second tier.** The scan
        // stops at the first key or value it cannot certify, and a
        // field drawn from the full ingredient lists is canonical only
        // about 60% of the time -- so a 20-field object built that way
        // survives to its 17th key roughly once in 30,000, and neither
        // the `KeyHashes` seeding nor the table ever runs. Most wide
        // objects therefore draw canonical-only content; the rest are
        // left alone so the decline path is swept at width too. (The
        // testing skill's rule that a fuzz route's weight is part of the
        // claim: the assertions at the end of this test pin both.)
        let canonical_content = widened && rng.random_bool(0.8);
        // Occasionally force a repeated key, deliberately -- the
        // duplicate-key rule needs positive coverage from the
        // generator too, not just the hand-picked corpus. `key_0`
        // captures index 0's *exact* bytes (as written to `out`, not
        // regenerated from a second RNG -- a second draw would almost
        // certainly produce a different string, defeating the whole
        // point) so a later index can push a byte-for-byte copy,
        // guaranteeing a real duplicate rather than a merely-possible
        // one.
        let dup_key: Option<usize> = if n > 1 && rng.random_bool(0.25) {
            Some(rng.random_range(1..n))
        } else {
            None
        };
        let mut key_0: Vec<u8> = Vec::new();
        for i in 0..n {
            if i > 0 {
                out.push(b',');
            }
            if dup_key == Some(i) {
                out.extend_from_slice(&key_0);
            } else {
                let key_start = out.len();
                if canonical_content {
                    gen_canonical_string(rng, i, out);
                } else {
                    gen_string(rng, out);
                }
                if i == 0 {
                    key_0 = out[key_start..].to_vec();
                }
            }
            out.push(b':');
            if canonical_content {
                gen_canonical_scalar(rng, out);
            } else {
                gen_value(rng, depth - 1, out, wide);
            }
        }
        out.push(b'}');
    }

    // The canonical-prefix boundary both `CANONICAL_*` constants name,
    // pinned rather than assumed: reorder either ingredient list and
    // this fails here instead of silently making every wide object
    // decline again (and the whole second-tier sweep vacuous).
    for (k, ingredient) in STRING_INGREDIENTS.iter().enumerate() {
        assert_eq!(
            is_canonical_compact_jq_span(&json_string_token(ingredient)),
            k < CANONICAL_STRINGS,
            "string ingredient {k} is on the wrong side of CANONICAL_STRINGS: {ingredient:?}"
        );
    }
    for (k, ingredient) in NUMBER_INGREDIENTS.iter().enumerate() {
        assert_eq!(
            is_canonical_compact_jq_span(ingredient.as_bytes()),
            k < CANONICAL_NUMBERS,
            "number ingredient {k} is on the wrong side of CANONICAL_NUMBERS: {ingredient}"
        );
    }

    let mut mismatches = Vec::new();
    let mut gate_mismatches = Vec::new();
    let mut canonical_count = 0usize;
    let mut wide_documents = 0usize;
    let mut canonical_wide_documents = 0usize;
    const ITERATIONS: u64 = 2000;
    for seed in 0..ITERATIONS {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut doc = Vec::new();
        let mut wide = 0usize;
        gen_value(&mut rng, 3, &mut doc, &mut wide);
        if wide > 0 {
            wide_documents += 1;
        }

        let checker_says_canonical = is_canonical_compact_jq_span(&doc);
        let rerendered = render_compact_jq_by_rerender(&doc);
        let actually_round_trips = rerendered.as_deref() == Some(doc.as_slice());
        // `&& is_ok()`: the scan certifies "canonical *given* valid
        // UTF-8" and the gate's own `from_utf8` supplies the given
        // (#2608 follow-up), so the predicate alone makes no claim
        // about an invalid-UTF-8 document -- the gate check just below
        // is what covers those, and covers them more strongly.
        if checker_says_canonical && core::str::from_utf8(&doc).is_ok() {
            canonical_count += 1;
            if wide > 0 {
                canonical_wide_documents += 1;
            }
            // One direction only -- see this test's own doc comment
            // for why the converse is not asserted here.
            if !actually_round_trips {
                mismatches.push((seed, doc.clone()));
            }
        }
        // The whole echo *branch*, not just the predicate: it must
        // produce exactly what the fall-through re-render would, on
        // every generated document regardless of which side of the
        // gate it lands -- including every invalid-UTF-8 one, where
        // "the gate declines and the re-render answers" is the entire
        // contract. This is also what drives the branch's
        // `debug_assert_eq!` that the scan's end agrees with
        // `text_range`'s over the whole sweep (#2608 follow-up).
        if render_compact_jq_through_gate(&doc)
            != rerendered.map(|b| String::from_utf8_lossy(&b).into_owned())
        {
            gate_mismatches.push((seed, doc.clone()));
        }
    }

    assert!(
        mismatches.is_empty(),
        "{} of {ITERATIONS} generated documents were certified canonical but did not round-trip; first few: {:#?}",
        mismatches.len(),
        mismatches
            .iter()
            .take(5)
            .map(|(seed, doc)| (*seed, String::from_utf8_lossy(doc).into_owned()))
            .collect::<Vec<_>>()
    );
    assert!(
        gate_mismatches.is_empty(),
        "{} of {ITERATIONS} generated documents rendered differently through `stream_json`'s echo branch than through the re-render; first few: {:#?}",
        gate_mismatches.len(),
        gate_mismatches
            .iter()
            .take(5)
            .map(|(seed, doc)| (*seed, String::from_utf8_lossy(doc).into_owned()))
            .collect::<Vec<_>>()
    );
    // Sanity: the generator must actually exercise the fast path some
    // of the time, or this whole test would pass vacuously by only
    // ever generating non-canonical documents.
    assert!(
        canonical_count > ITERATIONS as usize / 20,
        "generator produced too few canonical documents to be a meaningful sweep: {canonical_count}/{ITERATIONS}"
    );
    // The same sanity check for the *second* key tier, which the
    // narrow generator never reached (#2608 review): a document has to
    // carry an object wider than `PAIRWISE_SPAN_SCAN_LIMIT` before the
    // `KeyHashes` seeding and table paths run at all, and a document
    // that is also *certified* before either path can have said yes.
    assert!(
        wide_documents > ITERATIONS as usize / 20,
        "generator produced too few wide objects to exercise the table tier: {wide_documents}/{ITERATIONS}"
    );
    assert!(
        canonical_wide_documents > ITERATIONS as usize / 100,
        "too few generated documents both carried a wide object and were certified canonical -- the table tier's *accept* path is the one a decline can never exercise: {canonical_wide_documents}/{ITERATIONS}"
    );
}

// #1576 coverage: `stream_json_sequence`'s empty case. `map(...)` over
// an empty array (or one whose every element a `select` dropped) drains
// to zero cursors, and the writer still owes the caller a well-formed
// `[]` -- not the bare `[` + `]` the general loop would emit around no
// elements at a non-zero indent.
#[test]
fn test_json_cursor_streams_empty_sequence_json_1576() {
    let cursors: [JsonCursor<'_, Vec<u64>>; 0] = [];
    for indent in [IndentSpec::COMPACT, IndentSpec::spaces(2)] {
        let mut out = String::new();
        JsonCursor::stream_sequence_json(
            &cursors,
            &mut out,
            indent,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
        assert_eq!(out, "[]");
    }
}

#[test]
fn test_stream_yaml_rejects_sort_keys() {
    let json = br#"{"b": 1, "a": 2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let mut out = String::new();
    assert!(root
        .stream_yaml(&mut out, IndentSpec::COMPACT, true)
        .is_err());

    // sort_keys: false on the same input still takes the normal path
    // (exact formatting of JSON->YAML conversion is covered elsewhere;
    // this just confirms the new guard doesn't reject the false case).
    out.clear();
    assert!(root
        .stream_yaml(&mut out, IndentSpec::COMPACT, false)
        .is_ok());
    assert!(!out.is_empty(), "{out:?}");
}

/// #1615 converted every arm of `stream_json_as_yaml` to `StreamResult`,
/// but only its string and nested-container arms had any coverage --
/// integers, floats, empty containers and the block-style closers were all
/// reformatted blind. This walks one document through every arm, in both
/// block and flow style, so a future edit to any of them is caught.
///
/// The `StandardJson::Error` arm is deliberately not exercised: it still
/// writes `null` for a *structural* malformation (#1194's class, not a
/// decode failure), and reaching it needs a malformed index rather than a
/// document this constructor can build.
#[test]
fn test_stream_yaml_covers_every_value_arm_1615() {
    let json = br#"{"i": 42, "neg": -7, "f": 1.5, "t": true, "fa": false,
                        "n": null, "s": "x", "ea": [], "eo": {},
                        "arr": [1, "two", [3], {"k": 4}],
                        "obj": {"nested": {"deep": [5]}}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    // Block style (indent 2) and flow style (COMPACT) take different
    // branches for every container arm, so both are walked.
    for indent in [IndentSpec::spaces(2), IndentSpec::COMPACT] {
        let mut out = String::new();
        root.stream_yaml(&mut out, indent, false)
            .expect("a fully decodable document must stream");
        for expected in ["42", "-7", "1.5", "true", "false", "null", "x", "[]", "{}"] {
            assert!(
                out.contains(expected),
                "missing {expected:?} in {out:?} (indent {indent:?})"
            );
        }
    }
}

#[test]
fn test_cursor_line_column() {
    // JsonCursor previously had no `line()`/`column()` at all — it fell
    // through to `DocumentCursor`'s `0` default even at the root (#532).
    let json = b"{\n  \"a\": 1,\n  \"b\": 2\n}";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    assert_eq!(root.line(), 1);
    assert_eq!(root.column(), 1);

    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let b_cursor = fields.find_cursor("b").unwrap().expect("field b");
    assert_eq!(b_cursor.line(), 3);
    assert_eq!(b_cursor.column(), 8);
}

#[test]
fn test_empty_object() {
    let json = br"{}";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => {
            assert!(fields.is_empty());
        }
        _ => panic!("expected object"),
    }
}

#[test]
fn test_empty_array() {
    let json = br"[]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Array(elements) => {
            assert!(elements.is_empty());
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn test_simple_values() {
    // Test boolean true
    let json = b"true";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(matches!(root.value(), StandardJson::Bool(true)));

    // Test boolean false
    let json = b"false";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(matches!(root.value(), StandardJson::Bool(false)));

    // Test null
    let json = b"null";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(matches!(root.value(), StandardJson::Null));
}

#[test]
fn test_number() {
    let json = b"42";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Number(n) => {
            assert_eq!(n.as_i64().unwrap(), 42);
        }
        _ => panic!("expected number"),
    }
}

#[test]
fn test_string() {
    let json = br#""hello""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            assert_eq!(s.as_str().unwrap(), "hello");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_object_single_field() {
    let json = br#"{"name": "Alice"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => {
            assert!(!fields.is_empty());

            // Uncons the first field
            let (field, rest) = fields.uncons().expect("should have one field");

            // Check key
            match field.key() {
                StandardJson::String(s) => {
                    assert_eq!(s.as_str().unwrap(), "name");
                }
                _ => panic!("expected string key"),
            }

            // Check value
            match field.value() {
                StandardJson::String(s) => {
                    assert_eq!(s.as_str().unwrap(), "Alice");
                }
                _ => panic!("expected string value"),
            }

            // Rest should be empty
            assert!(rest.is_empty());
        }
        _ => panic!("expected object"),
    }
}

#[test]
fn test_object_multiple_fields() {
    let json = br#"{"name": "Bob", "age": 30}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => {
            // First field: name
            let (field1, rest1) = fields.uncons().expect("should have first field");
            match field1.key() {
                StandardJson::String(s) => assert_eq!(s.as_str().unwrap(), "name"),
                _ => panic!("expected string key"),
            }
            match field1.value() {
                StandardJson::String(s) => assert_eq!(s.as_str().unwrap(), "Bob"),
                _ => panic!("expected string value"),
            }

            // Second field: age
            let (field2, rest2) = rest1.uncons().expect("should have second field");
            match field2.key() {
                StandardJson::String(s) => assert_eq!(s.as_str().unwrap(), "age"),
                _ => panic!("expected string key"),
            }
            match field2.value() {
                StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 30),
                _ => panic!("expected number value"),
            }

            // No more fields
            assert!(rest2.is_empty());
        }
        _ => panic!("expected object"),
    }
}

#[test]
fn test_object_find_field() {
    let json = br#"{"name": "Charlie", "age": 25, "city": "NYC"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => {
            // Find existing field
            match fields.find("age").unwrap() {
                Some(StandardJson::Number(n)) => assert_eq!(n.as_i64().unwrap(), 25),
                _ => panic!("expected number"),
            }

            // Find first field
            match fields.find("name").unwrap() {
                Some(StandardJson::String(s)) => assert_eq!(s.as_str().unwrap(), "Charlie"),
                _ => panic!("expected string"),
            }

            // Find last field
            match fields.find("city").unwrap() {
                Some(StandardJson::String(s)) => assert_eq!(s.as_str().unwrap(), "NYC"),
                _ => panic!("expected string"),
            }

            // Non-existent field
            assert!(fields.find("missing").unwrap().is_none());
        }
        _ => panic!("expected object"),
    }
}

/// #1251: a duplicate JSON key must resolve to its *last* value,
/// matching real jq / RFC 8259 -- this used to return the first,
/// diverging from `.a` field access in real jq (`{"a":1,"a":3}|.a`
/// is `3`, not `1`).
#[test]
fn test_object_find_field_duplicate_key_last_wins_1251() {
    let json = br#"{"a": 1, "b": 2, "a": 3}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => {
            match fields.find("a").unwrap() {
                Some(StandardJson::Number(n)) => assert_eq!(n.as_i64().unwrap(), 3),
                other => panic!("expected number 3, got {other:?}"),
            }
            let value_cursor = fields
                .find_cursor("a")
                .unwrap()
                .expect("should find a cursor");
            match value_cursor.value() {
                StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 3),
                other => panic!("expected number 3, got {other:?}"),
            }
        }
        _ => panic!("expected object"),
    }
}

/// #1247: an object key that fails to decode must not end the field
/// search. `find`/`find_cursor` used to `?` out of the whole function on
/// the first undecodable key, so every *valid* field after it became
/// invisible to lookup -- `.b` answered `null` on `{"\ud800":1,"b":2}`
/// even though `keys`/`length`, which never decode, still reported `b`.
#[test]
fn test_object_find_skips_undecodable_key_1247() {
    // Both halves of "fails to decode": an unpaired surrogate escape and
    // a raw invalid UTF-8 byte. Each is a structurally valid `String`
    // token that `as_str()` rejects.
    let cases: [&[u8]; 2] = [br#"{"\ud800": 1, "b": 2}"#, b"{\"\xff\": 1, \"b\": 2}"];
    for json in cases {
        let index = JsonIndex::build(json);
        let root = index.root(json);

        let StandardJson::Object(fields) = root.value() else {
            panic!("expected object");
        };
        match fields.find("b").unwrap() {
            Some(StandardJson::Number(n)) => assert_eq!(n.as_i64().unwrap(), 2),
            other => panic!("expected number 2, got {other:?}"),
        }
        let cursor = fields
            .find_cursor("b")
            .unwrap()
            .expect("find_cursor should reach b past an undecodable key");
        match cursor.value() {
            StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 2),
            other => panic!("expected number 2, got {other:?}"),
        }
    }
}

/// #1995: `JsonFields::find` (not just its `find_cursor` sibling,
/// already covered end-to-end via the CLI's `.b` dispatch) raises on a
/// non-string sibling key too -- exercised directly here since `find`'s
/// only production caller (`eval.rs`'s own separate evaluator) isn't
/// reachable from the CLI test suite with raw document text.
#[test]
fn test_object_find_raises_on_non_string_sibling_key_1995() {
    let json = br#"{"a":1,123:2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let err = fields
        .find("a")
        .expect_err("non-string sibling key must raise");
    assert!(
        err.to_string().contains("expected string key"),
        "unexpected error: {err}"
    );
}

/// #2261: `find_cursor` walks every field regardless of `name` (it must,
/// to honour last-duplicate-key-wins), so a trailing stray comma after
/// the object's real last field (`{"a":1,}`) is caught here too --
/// whether or not `name` matches anything, matching real jq's own
/// behavior (a malformed document can't be parsed at all, so *every*
/// field access into it raises).
#[test]
fn test_find_cursor_rejects_trailing_comma_after_real_last_field_2261() {
    let json = br#"{"a":1,}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    for name in ["a", "nonexistent"] {
        let err = fields
            .find_cursor(name)
            .expect_err(&format!("{name}: trailing comma should raise"));
        assert!(
            err.message.contains("Invalid JSON text"),
            "{name}: message: {}",
            err.message
        );
    }
}

/// #2261: unlike the single-real-field case above, a duplicate key
/// followed by a trailing stray comma (`{"a":1,"b":2,"a":3,}`) must
/// still raise -- `find_cursor`'s own winning-occurrence resolution
/// (last-duplicate-key-wins) and the #2261 trailing-gap check are two
/// independent questions the walk answers from the same pass, and a
/// non-matching key's own gap must not stop the walk before it reaches
/// the object's real last field.
#[test]
fn test_find_cursor_rejects_trailing_comma_with_duplicate_key_2261() {
    let json = br#"{"a":1,"b":2,"a":3,}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    for name in ["a", "b"] {
        let err = fields
            .find_cursor(name)
            .expect_err(&format!("{name}: trailing comma should raise"));
        assert!(
            err.message.contains("Invalid JSON text"),
            "{name}: message: {}",
            err.message
        );
    }
}

/// #2261: well-formed objects (including a duplicate key, so the
/// winning-occurrence resolution above is exercised alongside the new
/// trailing-gap check) are unaffected.
#[test]
fn test_find_cursor_wellformed_unaffected_by_trailing_comma_check_2261() {
    for json in [
        br#"{"a":1}"#.as_slice(),
        br#"{"a":1,"b":2}"#.as_slice(),
        br#"{"a":1,"b":2,"a":3}"#.as_slice(),
    ] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let StandardJson::Object(fields) = root.value() else {
            panic!("{json:?}: expected object");
        };
        let cursor = fields
            .find_cursor("a")
            .unwrap_or_else(|e| panic!("{json:?}: {e:?}"));
        assert!(cursor.is_some(), "{json:?}: expected to find `a`");
    }
}

/// #2288: `find` (unlike `find_cursor`, already fixed for this shape)
/// had no #1677 delimiter check at all -- a missing `:` before the
/// winning occurrence's value used to slip through silently.
#[test]
fn test_find_rejects_missing_colon_before_winning_value_2288() {
    let json = br#"{"a" 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let err = fields
        .find("a")
        .expect_err("missing colon before value should raise");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

/// #2288: the sibling gap on the *other* side of the winning
/// occurrence's key -- a missing `,` before a non-first key (as
/// opposed to the missing `:` after it, tested above).
#[test]
fn test_find_rejects_missing_comma_before_winning_key_2288() {
    let json = br#"{"a":1"b":2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let err = fields
        .find("b")
        .expect_err("missing comma before a non-first key should raise");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

/// #2288: same shape, but the winning occurrence is a *later* duplicate
/// -- `find`'s last-duplicate-key-wins resolution must still validate
/// only the actual winner's own delimiters, not an earlier, superseded
/// occurrence's (which may be perfectly well-formed).
#[test]
fn test_find_rejects_missing_colon_on_winning_duplicate_2288() {
    let json = br#"{"a":1,"a" 2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let err = fields
        .find("a")
        .expect_err("missing colon on the winning duplicate should raise");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

/// #2288: the mirror image of the two tests above -- an *earlier*,
/// non-winning duplicate's own missing colon must be ignored once a
/// later, well-formed occurrence supersedes it. Pins the doc comment's
/// own key claim ("an earlier same-named field's own delimiter gap is
/// moot once a later one supersedes it") in the direction the other
/// two tests don't cover.
#[test]
fn test_find_ignores_missing_colon_on_superseded_earlier_duplicate_2288() {
    let json = br#"{"a" 1,"a":2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    let value = fields
        .find("a")
        .unwrap_or_else(|e| panic!("superseded duplicate's own gap should be ignored: {e:?}"));
    match value {
        Some(StandardJson::Number(n)) => assert_eq!(n.as_i64().unwrap(), 2),
        other => panic!("expected the winning duplicate's value 2, got {other:?}"),
    }
}

/// #2288: `find` (unlike `find_cursor`, already fixed for this shape by
/// #2261) had no trailing-stray-comma check either -- a trailing `,`
/// after the object's real last field used to slip through silently,
/// whether or not `name` matched anything.
#[test]
fn test_find_rejects_trailing_comma_after_real_last_field_2288() {
    let json = br#"{"a":1,}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let StandardJson::Object(fields) = root.value() else {
        panic!("expected object");
    };
    for name in ["a", "nonexistent"] {
        let err = fields
            .find(name)
            .expect_err(&format!("{name}: trailing comma should raise"));
        assert!(
            err.message.contains("Invalid JSON text"),
            "{name}: message: {}",
            err.message
        );
    }
}

/// #2288: well-formed objects (including a duplicate key, exercising
/// the same winning-occurrence resolution as the tests above) are
/// unaffected by the new delimiter and trailing-comma checks.
/// #7449: a cursor's truthiness is `is_falsy`'s answer negated for every
/// value the index reads, a container and a string with a bad escape
/// included, and a decode failure for a token it could not read.
#[test]
fn test_cursor_truthiness_raises_only_for_an_unreadable_token_7449() {
    let json: &[u8] = br#"[null,false,true,0,"",[tru],{"a":nul},"\x",tru,nulll,x,1.2.3,-,1e]"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let mut child = root.first_child();
    let mut verdicts = Vec::new();
    while let Some(c) = child {
        let verdict = c.truthiness();
        if let Ok(truthy) = verdict {
            assert_eq!(truthy, !c.is_falsy(), "{:?}", c.value());
        }
        verdicts.push(verdict.ok());
        child = c.next_sibling();
    }
    let readable = [Some(false), Some(false), Some(true), Some(true), Some(true)];
    let containers_and_strings = [Some(true), Some(true), Some(true)];
    let unreadable = [None; 6];
    let want: Vec<Option<bool>> = readable
        .into_iter()
        .chain(containers_and_strings)
        .chain(unreadable)
        .collect();
    assert_eq!(verdicts, want);
}

#[test]
fn test_find_wellformed_unaffected_by_delimiter_check_2288() {
    for json in [
        br#"{"a":1}"#.as_slice(),
        br#"{"a":1,"b":2}"#.as_slice(),
        br#"{"a":1,"b":2,"a":3}"#.as_slice(),
    ] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let StandardJson::Object(fields) = root.value() else {
            panic!("{json:?}: expected object");
        };
        let value = fields
            .find("a")
            .unwrap_or_else(|e| panic!("{json:?}: {e:?}"));
        assert!(value.is_some(), "{json:?}: expected to find `a`");
    }
}

/// #7448: the three name walks raise on a one-member object whose lone
/// child has no partner, for the name it holds and for any other. There
/// is no last value behind it for the trailing-gap check to read, so this
/// answered `Ok(None)`.
#[test]
fn test_find_walks_reject_a_lone_unpaired_child_7448() {
    for json in [
        br#"{"a":}"#.as_slice(),
        br#"{"a"}"#.as_slice(),
        br#"{"a":@}"#.as_slice(),
        br#"{"a":,}"#.as_slice(),
        br"{:1}".as_slice(),
    ] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let StandardJson::Object(fields) = root.value() else {
            panic!("{json:?}: expected object");
        };
        assert!(fields.ends_unpaired(), "{json:?}");
        for name in ["a", "b"] {
            let find = fields.find(name).map(|v| v.is_some());
            let cursor = fields.find_cursor_counted(name).0.map(|c| c.is_some());
            let mut found = [None];
            let several = fields.find_cursors_counted(&[name], &mut found).0;
            for (walk, err) in [
                ("find", find.err()),
                ("find_cursor_counted", cursor.err()),
                ("find_cursors_counted", several.err()),
            ] {
                let err = err.unwrap_or_else(|| panic!("{json:?} {walk}({name}) answered"));
                assert!(
                    err.message.contains("Invalid JSON text"),
                    "{json:?} {walk}: {}",
                    err.message
                );
            }
        }
    }
}

#[test]
fn test_array_single_element() {
    let json = br"[42]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Array(elements) => {
            assert!(!elements.is_empty());

            let (elem, rest) = elements.uncons().expect("should have one element");
            match elem {
                StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 42),
                _ => panic!("expected number"),
            }

            assert!(rest.is_empty());
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn test_array_multiple_elements() {
    let json = br"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Array(elements) => {
            let (e1, rest1) = elements.uncons().expect("first");
            let (e2, rest2) = rest1.uncons().expect("second");
            let (e3, rest3) = rest2.uncons().expect("third");

            match e1 {
                StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 1),
                _ => panic!("expected number"),
            }
            match e2 {
                StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 2),
                _ => panic!("expected number"),
            }
            match e3 {
                StandardJson::Number(n) => assert_eq!(n.as_i64().unwrap(), 3),
                _ => panic!("expected number"),
            }

            assert!(rest3.is_empty());
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn test_array_get() {
    let json = br#"["a", "b", "c"]"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Array(elements) => {
            match elements.get(0) {
                Some(StandardJson::String(s)) => assert_eq!(s.as_str().unwrap(), "a"),
                _ => panic!("expected string at index 0"),
            }
            match elements.get(1) {
                Some(StandardJson::String(s)) => assert_eq!(s.as_str().unwrap(), "b"),
                _ => panic!("expected string at index 1"),
            }
            match elements.get(2) {
                Some(StandardJson::String(s)) => assert_eq!(s.as_str().unwrap(), "c"),
                _ => panic!("expected string at index 2"),
            }
            assert!(elements.get(3).is_none());
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn test_nested_object() {
    let json = br#"{"person": {"name": "Dave"}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => match fields.find("person").unwrap() {
            Some(StandardJson::Object(inner_fields)) => match inner_fields.find("name").unwrap() {
                Some(StandardJson::String(s)) => {
                    assert_eq!(s.as_str().unwrap(), "Dave");
                }
                _ => panic!("expected string"),
            },
            _ => panic!("expected nested object"),
        },
        _ => panic!("expected object"),
    }
}

#[test]
fn test_array_of_objects() {
    let json = br#"[{"a": 1}, {"b": 2}]"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Array(elements) => {
            // First object
            match elements.get(0) {
                Some(StandardJson::Object(fields)) => match fields.find("a").unwrap() {
                    Some(StandardJson::Number(n)) => assert_eq!(n.as_i64().unwrap(), 1),
                    _ => panic!("expected number"),
                },
                _ => panic!("expected object"),
            }

            // Second object
            match elements.get(1) {
                Some(StandardJson::Object(fields)) => match fields.find("b").unwrap() {
                    Some(StandardJson::Number(n)) => assert_eq!(n.as_i64().unwrap(), 2),
                    _ => panic!("expected number"),
                },
                _ => panic!("expected object"),
            }
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn test_negative_number() {
    let json = b"-123";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Number(n) => {
            assert_eq!(n.as_i64().unwrap(), -123);
        }
        _ => panic!("expected number"),
    }
}

#[test]
fn test_float_number() {
    let json = b"1.23456";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Number(n) => {
            let f = n.as_f64().unwrap();
            assert!((f - 1.23456).abs() < 0.0001);
        }
        _ => panic!("expected number"),
    }
}

#[test]
fn test_immutable_iteration() {
    // Test that iteration is truly immutable - we can iterate multiple times
    let json = br"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    if let StandardJson::Array(elements) = root.value() {
        // First iteration
        let (e1, rest1) = elements.uncons().unwrap();
        assert!(matches!(e1, StandardJson::Number(_)));

        // Start over - elements is still valid
        let (e1_again, _) = elements.uncons().unwrap();
        assert!(matches!(e1_again, StandardJson::Number(_)));

        // Continue first iteration
        let (e2, _) = rest1.uncons().unwrap();
        assert!(matches!(e2, StandardJson::Number(_)));
    }
}

// ========================================================================
// Escape sequence tests
// ========================================================================

#[test]
fn test_string_no_escapes_is_borrowed() {
    let json = br#""hello world""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            // Should be Cow::Borrowed for strings without escapes
            assert!(matches!(result, Cow::Borrowed(_)));
            assert_eq!(&*result, "hello world");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_quote() {
    let json = br#""hello\"world""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\"world");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_backslash() {
    let json = br#""hello\\world""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\\world");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_slash() {
    let json = br#""hello\/world""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello/world");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_newline() {
    let json = br#""hello\nworld""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\nworld");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_tab() {
    let json = br#""hello\tworld""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\tworld");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_carriage_return() {
    let json = br#""hello\rworld""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\rworld");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_backspace() {
    let json = br#""hello\bworld""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\u{0008}world");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_escaped_formfeed() {
    let json = br#""hello\fworld""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "hello\u{000C}world");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_unicode_escape_bmp() {
    // \u0041 is 'A'
    let json = br#""\u0041""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "A");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_unicode_escape_euro() {
    // \u20AC is €
    let json = br#""\u20AC""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "€");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_unicode_escape_lowercase() {
    // \u00e9 is é (lowercase hex)
    let json = br#""\u00e9""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "é");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_unicode_surrogate_pair() {
    // \uD83D\uDE00 is 😀 (U+1F600)
    let json = br#""\uD83D\uDE00""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "😀");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_multiple_escapes() {
    let json = br#""line1\nline2\ttab\r\n""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "line1\nline2\ttab\r\n");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_mixed_escapes_and_unicode() {
    let json = br#""Price: \u20AC100\nTax: \u00A310""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "Price: €100\nTax: £10");
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_invalid_escape() {
    let json = br#""\x""#; // \x is not valid JSON
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            assert_eq!(s.as_str(), Err(JsonError::InvalidEscape));
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_lone_high_surrogate() {
    // Lone high surrogate without low surrogate
    let json = br#""\uD83D""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            assert_eq!(s.as_str(), Err(JsonError::InvalidUnicodeEscape));
        }
        _ => panic!("expected string"),
    }
}

/// #2008: a lone low surrogate is a different case from the lone high
/// surrogate above -- real jq 1.7.1 doesn't reject it at all, it
/// substitutes U+FFFD and accepts the document (confirmed live:
/// `{"a":"\udc00"}` decodes to `{"a":"\u{FFFD}"}`, exit 0). Matches that
/// instead of erroring, unlike the high-surrogate case, which stays the
/// already-documented "echo the raw span" leniency since jq genuinely
/// rejects it.
#[test]
fn test_string_lone_low_surrogate() {
    // Lone low surrogate
    let json = br#""\uDE00""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            let result = s.as_str().unwrap();
            assert_eq!(&*result, "\u{FFFD}");
        }
        _ => panic!("expected string"),
    }
}

/// #2008: pins the exact range boundary and mid-string/multiple-escape
/// cases the issue's own repro covers.
#[test]
fn test_string_lone_low_surrogate_range_and_mid_string_2008() {
    for (json, want) in [
        (&br#""\uDC00""#[..], "\u{FFFD}"),
        (&br#""\uDFFF""#[..], "\u{FFFD}"),
        (&br#""x\uDC00y""#[..], "x\u{FFFD}y"),
    ] {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        match root.value() {
            StandardJson::String(s) => {
                let result = s.as_str().unwrap();
                assert_eq!(&*result, want, "json={json:?}");
            }
            _ => panic!("expected string for json={json:?}"),
        }
    }
}

#[test]
fn test_string_invalid_unicode_hex() {
    // Invalid hex digit
    let json = br#""\uXXXX""#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::String(s) => {
            assert_eq!(s.as_str(), Err(JsonError::InvalidUnicodeEscape));
        }
        _ => panic!("expected string"),
    }
}

#[test]
fn test_string_with_escaped_key_in_object() {
    let json = br#"{"na\nme": "value"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    match root.value() {
        StandardJson::Object(fields) => {
            // find should handle escaped keys
            let (field, _) = fields.uncons().unwrap();
            match field.key() {
                StandardJson::String(s) => {
                    assert_eq!(&*s.as_str().unwrap(), "na\nme");
                }
                _ => panic!("expected string key"),
            }
        }
        _ => panic!("expected object"),
    }
}

// ========================================================================
// Iterator tests
// ========================================================================

#[test]
fn test_json_fields_iterator() {
    let json = br#"{"a": 1, "b": 2, "c": 3}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    if let StandardJson::Object(fields) = root.value() {
        let keys: Vec<_> = fields
            .map(|f| {
                if let StandardJson::String(s) = f.key() {
                    s.as_str().unwrap().into_owned()
                } else {
                    panic!("expected string key")
                }
            })
            .collect();
        assert_eq!(keys, vec!["a", "b", "c"]);
    } else {
        panic!("expected object");
    }
}

#[test]
fn test_json_elements_iterator() {
    let json = br"[1, 2, 3, 4, 5]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    if let StandardJson::Array(elements) = root.value() {
        let nums: Vec<_> = elements
            .filter_map(|e| {
                if let StandardJson::Number(n) = e {
                    n.as_i64().ok()
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(nums, vec![1, 2, 3, 4, 5]);
    } else {
        panic!("expected array");
    }
}

#[test]
fn test_iterator_empty_object() {
    let json = br"{}";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    if let StandardJson::Object(fields) = root.value() {
        assert_eq!(fields.count(), 0);
    } else {
        panic!("expected object");
    }
}

#[test]
fn test_iterator_empty_array() {
    let json = br"[]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    if let StandardJson::Array(elements) = root.value() {
        assert_eq!(elements.count(), 0);
    } else {
        panic!("expected array");
    }
}

// ========================================================================
// Display tests
// ========================================================================

#[test]
fn test_json_error_display() {
    use std::string::ToString;
    assert_eq!(
        JsonError::InvalidUtf8.to_string(),
        "invalid UTF-8 in string"
    );
    assert_eq!(
        JsonError::InvalidNumber.to_string(),
        "invalid number format"
    );
    assert_eq!(
        JsonError::InvalidEscape.to_string(),
        "invalid escape sequence in string"
    );
    assert_eq!(
        JsonError::InvalidUnicodeEscape.to_string(),
        "invalid unicode escape sequence"
    );
}

// ========================================================================
// Fast traversal tests (is_container, children)
// ========================================================================

#[test]
fn test_is_container_object() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(root.is_container());
}

#[test]
fn test_is_container_array() {
    let json = br"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    assert!(root.is_container());
}

#[test]
fn test_is_container_empty_object() {
    let json = br"{}";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    // Empty containers have no children, so is_container returns false
    assert!(!root.is_container());
}

#[test]
fn test_is_container_empty_array() {
    let json = br"[]";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    // Empty containers have no children, so is_container returns false
    assert!(!root.is_container());
}

#[test]
fn test_is_container_leaf_values() {
    // String
    let json = br#""hello""#;
    let index = JsonIndex::build(json);
    assert!(!index.root(json).is_container());

    // Number
    let json = b"42";
    let index = JsonIndex::build(json);
    assert!(!index.root(json).is_container());

    // Boolean
    let json = b"true";
    let index = JsonIndex::build(json);
    assert!(!index.root(json).is_container());

    // Null
    let json = b"null";
    let index = JsonIndex::build(json);
    assert!(!index.root(json).is_container());
}

#[test]
fn test_children_array() {
    let json = br"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    // Count children using the fast iterator
    let count: usize = root.children().count();
    assert_eq!(count, 3);
}

#[test]
fn test_children_object() {
    let json = br#"{"a": 1, "b": 2}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    // Object children include both keys and values
    // {"a": 1, "b": 2} -> children are: "a", 1, "b", 2
    let count: usize = root.children().count();
    assert_eq!(count, 4);
}

#[test]
fn test_children_nested() {
    let json = br#"{"arr": [1, 2]}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    // Root's direct children: "arr", [1, 2]
    let direct_children: Vec<_> = root.children().collect();
    assert_eq!(direct_children.len(), 2);

    // The array has 2 children: 1, 2
    let array_cursor = direct_children[1]; // [1, 2]
    assert!(array_cursor.is_container());
    assert_eq!(array_cursor.children().count(), 2);
}

#[test]
fn test_children_empty() {
    let json = br"[]";
    let index = JsonIndex::build(json);
    let root = index.root(json);

    assert_eq!(root.children().count(), 0);
}

#[test]
fn test_children_recursive_count() {
    // Test that recursive counting works correctly
    let json = br#"{"a": [1, 2], "b": {"c": 3}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    fn count_all(cursor: super::JsonCursor) -> usize {
        1 + cursor.children().map(count_all).sum::<usize>()
    }

    // Structure (BP nodes):
    // root object (1)
    //   "a" key (1)
    //   [1, 2] value (1)
    //     1 (1)
    //     2 (1)
    //   "b" key (1)
    //   {"c": 3} value (1)
    //     "c" key (1)
    //     3 value (1)
    // Total: 9 nodes
    assert_eq!(count_all(root), 9);
}

// ========================================================================
// Newline index tests
// ========================================================================

#[test]
fn test_newline_index_single_line() {
    let json = br#"{"name": "Alice"}"#;
    let index = JsonIndex::build(json);

    // All positions on line 1
    assert_eq!(index.to_line_column(0, json), (1, 1)); // '{'
    assert_eq!(index.to_line_column(8, json), (1, 9)); // ' '
    assert_eq!(index.to_line_column(16, json), (1, 17)); // '}'

    // Reverse lookup
    assert_eq!(index.to_offset(1, 1, json), Some(0));
    assert_eq!(index.to_offset(1, 9, json), Some(8));
    assert_eq!(index.to_offset(2, 1, json), None); // No line 2
}

#[test]
fn test_newline_index_multi_line() {
    let json = b"{\n  \"name\": \"Alice\"\n}";
    let index = JsonIndex::build(json);

    // Line 1: position 0 ('{')
    assert_eq!(index.to_line_column(0, json), (1, 1));
    assert_eq!(index.to_line_column(1, json), (1, 2)); // '\n'

    // Line 2: positions 2-18 ('  "name": "Alice"')
    assert_eq!(index.to_line_column(2, json), (2, 1)); // first space
    assert_eq!(index.to_line_column(4, json), (2, 3)); // '"'

    // Line 3: position 20 ('}')
    assert_eq!(index.to_line_column(20, json), (3, 1));

    // Reverse lookup
    assert_eq!(index.to_offset(1, 1, json), Some(0));
    assert_eq!(index.to_offset(2, 1, json), Some(2));
    assert_eq!(index.to_offset(3, 1, json), Some(20));
}

#[test]
fn test_newline_index_array() {
    // Layout: "[\n  1,\n  2,\n  3\n]"
    // Pos 0: '[' (line 1)
    // Pos 1: '\n'
    // Pos 2-5: '  1,' (line 2)
    // Pos 6: '\n'
    // Pos 7-10: '  2,' (line 3)
    // Pos 11: '\n'
    // Pos 12-14: '  3' (line 4)
    // Pos 15: '\n'
    // Pos 16: ']' (line 5)
    let json = b"[\n  1,\n  2,\n  3\n]";
    let index = JsonIndex::build(json);

    // Line 1: '['
    assert_eq!(index.to_line_column(0, json), (1, 1));

    // Line 2: '  1,' starts at position 2
    assert_eq!(index.to_line_column(2, json), (2, 1));
    assert_eq!(index.to_line_column(5, json), (2, 4)); // the comma

    // Line 3: '  2,' starts at position 7
    assert_eq!(index.to_line_column(7, json), (3, 1));

    // Line 4: '  3' starts at position 12
    assert_eq!(index.to_line_column(12, json), (4, 1));

    // Line 5: ']' starts at position 16
    assert_eq!(index.to_line_column(16, json), (5, 1));

    // Reverse lookup
    assert_eq!(index.to_offset(1, 1, json), Some(0));
    assert_eq!(index.to_offset(2, 1, json), Some(2));
    assert_eq!(index.to_offset(3, 1, json), Some(7));
    assert_eq!(index.to_offset(5, 1, json), Some(16));
}

#[test]
fn test_newline_index_crlf() {
    let json = b"{\r\n\"a\": 1\r\n}";
    let index = JsonIndex::build(json);

    // Line 1: '{'
    assert_eq!(index.to_line_column(0, json), (1, 1));

    // Line 2: '"a": 1' (starts at position 3, after \r\n)
    assert_eq!(index.to_line_column(3, json), (2, 1));
    assert_eq!(index.to_offset(2, 1, json), Some(3));

    // Line 3: '}' (starts at position 11, after \r\n)
    assert_eq!(index.to_line_column(11, json), (3, 1));
    assert_eq!(index.to_offset(3, 1, json), Some(11));
}

#[test]
fn test_newline_index_invalid_inputs() {
    let json = b"{\n\"a\": 1\n}";
    let index = JsonIndex::build(json);

    assert_eq!(index.to_offset(0, 1, json), None); // line 0 invalid
    assert_eq!(index.to_offset(1, 0, json), None); // column 0 invalid
}

#[test]
fn test_newline_index_round_trip() {
    let json = b"{\n  \"users\": [\n    {\"name\": \"Alice\"},\n    {\"name\": \"Bob\"}\n  ]\n}";
    let index = JsonIndex::build(json);

    // Test round-trip: offset -> line/column -> offset
    for offset in 0..json.len() {
        let (line, col) = index.to_line_column(offset, json);
        let result = index.to_offset(line, col, json);
        assert_eq!(
            result,
            Some(offset),
            "Round-trip failed for offset {offset}"
        );
    }
}

/// #1576: `JsonCursor` now implements `stream_sequence_json` (JSON
/// output only -- `stream_sequence_yaml`, JSON cursors rendered as a
/// YAML sequence, stays at the trait default and is pinned declining
/// below, a real gap tracked as a follow-up rather than folded into
/// this issue), which is what lets `GenericResult::stream_json`'s
/// `LazySeq` arm stream straight from cursors for JSON instead of
/// always materializing an `OwnedValue::Array`, mirroring what #757
/// already did for `YamlCursor`.
#[test]
fn test_json_cursor_streams_sequence_json_1576() {
    let json = br#"[{"a": 1}, {"b": 2}]"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let elements = root.value().as_array().unwrap();
    let (first, rest) = elements.uncons_cursor().unwrap();
    let (second, _) = rest.uncons_cursor().unwrap();
    let cursors = [first, second];

    assert!(
        <JsonCursor<'_, Vec<u64>> as DocumentCursor>::supports_sequence_streaming(),
        "JsonCursor has a sequence writer now; the probe must say so"
    );

    let mut out = String::new();
    JsonCursor::stream_sequence_json(
        &cursors,
        &mut out,
        IndentSpec::COMPACT,
        false,
        JsonConvention::Preserve,
    )
    .unwrap();
    assert_eq!(out, r#"[{"a":1},{"b":2}]"#);

    let mut out = String::new();
    JsonCursor::stream_sequence_json(
        &cursors,
        &mut out,
        IndentSpec::spaces(2),
        false,
        JsonConvention::Preserve,
    )
    .unwrap();
    assert_eq!(out, "[\n  {\n    \"a\": 1\n  },\n  {\n    \"b\": 2\n  }\n]");
}

/// `stream_sequence_yaml` (JSON cursors rendered as a YAML sequence)
/// stays at the `DocumentCursor` trait default -- out of #1576's scope
/// (JSON output only). Pinned the same way #757's original test pinned
/// both writers: the writer failing *before writing anything* is what
/// makes a future caller safe if it ever skips
/// `supports_sequence_streaming`'s probe -- but that probe itself now
/// answers `true` (see the JSON test above), so a caller that skips it
/// only to reach this arm would already be doing something else wrong.
#[test]
fn test_json_cursor_declines_sequence_streaming_yaml_757() {
    let json = br#"[{"a": 1}, {"b": 2}]"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let elements = root.value().as_array().unwrap();
    let (first, rest) = elements.uncons_cursor().unwrap();
    let (second, _) = rest.uncons_cursor().unwrap();
    let cursors = [first, second];

    for indent in [IndentSpec::COMPACT, IndentSpec::spaces(2)] {
        let mut out = String::new();
        assert!(
            JsonCursor::stream_sequence_yaml(&cursors, &mut out, indent, false).is_err(),
            "the default must decline, not half-write"
        );
        assert!(out.is_empty(), "nothing may reach `out`: {out:?}");
    }
}

// === text_range tests for containers (issue #137) ===

#[test]
fn test_text_range_nested_object_value() {
    let json = br#"{"key": {"key2": "value"}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let fields = root.value().as_object().unwrap();
    let (value, _) = fields.uncons().unwrap();
    let range = value.value_cursor().text_range().unwrap();
    assert_eq!(range, (8, 25));
}

#[test]
fn test_text_range_empty_object_value() {
    let json = br#"{"key": {}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let fields = root.value().as_object().unwrap();
    let (field, _) = fields.uncons().unwrap();
    let range = field.value_cursor().text_range().unwrap();
    assert_eq!(range, (8, 10));
    assert_eq!(&json[range.0..range.1], b"{}");
}

#[test]
fn test_text_range_empty_array_value() {
    let json = br#"{"list": []}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let fields = root.value().as_object().unwrap();
    let (field, _) = fields.uncons().unwrap();
    let range = field.value_cursor().text_range().unwrap();
    assert_eq!(range, (9, 11));
    assert_eq!(&json[range.0..range.1], b"[]");
}

#[test]
fn test_text_range_array_value() {
    let json = br#"{"items": [1, 2, 3]}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let fields = root.value().as_object().unwrap();
    let (field, _) = fields.uncons().unwrap();
    let range = field.value_cursor().text_range().unwrap();
    assert_eq!(range, (10, 19));
    assert_eq!(&json[range.0..range.1], b"[1, 2, 3]");
}

#[test]
fn test_text_range_second_field() {
    let json = br#"{"a": 1, "b": "hello"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let fields = root.value().as_object().unwrap();
    let (_, rest) = fields.uncons().unwrap();
    let (field_b, _) = rest.uncons().unwrap();
    let range = field_b.value_cursor().text_range().unwrap();
    assert_eq!(range, (14, 21));
    assert_eq!(&json[range.0..range.1], br#""hello""#);
}

#[test]
fn test_text_range_deeply_nested() {
    let json = br#"{"a": {"b": {"c": 1}}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);

    let fields = root.value().as_object().unwrap();
    let (field_a, _) = fields.uncons().unwrap();
    assert_eq!(field_a.value_cursor().text_range().unwrap(), (6, 21));
    assert_eq!(&json[6..21], br#"{"b": {"c": 1}}"#);

    let fields_b = field_a.value().as_object().unwrap();
    let (field_b, _) = fields_b.uncons().unwrap();
    assert_eq!(field_b.value_cursor().text_range().unwrap(), (12, 20));
    assert_eq!(&json[12..20], br#"{"c": 1}"#);

    let fields_c = field_b.value().as_object().unwrap();
    let (field_c, _) = fields_c.uncons().unwrap();
    assert_eq!(field_c.value_cursor().text_range().unwrap(), (18, 19));
    assert_eq!(&json[18..19], b"1");
}

#[test]
fn test_text_range_root_object() {
    let json = br#"{"a": 1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let range = root.text_range().unwrap();
    assert_eq!(range, (0, 8));
    assert_eq!(&json[range.0..range.1], br#"{"a": 1}"#);
}

#[test]
fn test_text_range_root_array() {
    let json = b"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let range = root.text_range().unwrap();
    assert_eq!(range, (0, 9));
    assert_eq!(&json[range.0..range.1], b"[1, 2, 3]");
}

/// Pins `number_literal_end`'s deliberate rejection of a dangling
/// exponent marker (#1218's documented example of the crate's 4-way
/// number-scanner divergence) -- a future edit that accidentally makes
/// this function lenient here, matching `nested_number_span`'s own
/// permissive contract, would defeat the whole reason it's the
/// stricter of the two (see the type's own doc comment).
#[test]
fn test_number_literal_end_rejects_dangling_exponent_marker_1218() {
    assert_eq!(number_literal_end(b"5e", 0), None);
    assert_eq!(number_literal_end(b"1E", 0), None);
    // A well-formed exponent still parses, so this isn't blanket
    // exponent-hostility.
    assert_eq!(number_literal_end(b"5e1", 0), Some(3));
}

/// #3035: `keyword_span` applies jq's *whole-token* rule (the run up to
/// jq's literal boundary must be exactly the keyword), not
/// longest-prefix acceptance. The boundary set is pinned by the same
/// live sweep that built [`jq_literal_run_end`]'s class: `[true<suffix>]`
/// against /usr/bin/jq 1.7.1 -- whitespace, `"`, `,`, `[`, `{`, `]`,
/// `}`, `:` end the token, every other byte (digits, letters, all
/// punctuation, NUL) continues it into one `Invalid literal` token.
#[test]
fn test_keyword_span_is_whole_token_not_prefix_3035() {
    // Exact token, followed by a jq terminator: the run is exactly the
    // keyword, so the span is the keyword's length.
    for (kw, term) in [
        (&b"true"[..], b' '),
        (&b"true"[..], b']'),
        (&b"true"[..], b'\n'),
        (&b"false"[..], b','),
        (&b"null"[..], b'}'),
        (&b"null"[..], b':'),
    ] {
        let doc = [kw, &[term][..]].concat();
        assert_eq!(
            keyword_span(&doc, 0, kw),
            Some(kw.len()),
            "{:?} + terminator {:?}",
            String::from_utf8_lossy(kw),
            term
        );
    }
    // Prefix-plus-suffix (`nullx`) and truncated (`nul`) tokens are not
    // the literal -- jq reports `Invalid literal` for both shapes.
    for doc in [
        &b"nullx"[..],
        &b"truex"[..],
        &b"falsey"[..],
        &b"null1"[..],
        &b"true1"[..],
        &b"false0"[..],
        &b"nul"[..],
        &b"tru"[..],
        &b"fals"[..],
        &b"nully"[..],
        &b"true!"[..],
        &b"false-"[..],
        &b"null+1"[..],
        &b"null.e"[..],
    ] {
        let kw: &[u8] = match doc[0] {
            b't' => b"true",
            b'f' => b"false",
            _ => b"null",
        };
        assert_eq!(
            keyword_span(doc, 0, kw),
            None,
            "{:?} must not resolve to the keyword",
            String::from_utf8_lossy(doc)
        );
    }
}

/// #3035: the nested-keyword decoders (`value_at`, and `text_range`
/// through them) surface a decode error for a malformed keyword token
/// instead of materializing the valid prefix out of it. The error value
/// is how the evaluator's `type`/`map(type)`/`.[] | type` arms now raise
/// the malformed-document error rather than answering `"error"`; the
/// `None` `text_range` is what the pretty/compact writers decline.
#[test]
fn test_keyword_decoding_requires_the_whole_token_3035() {
    for doc in [
        &b"[nullx]"[..],
        &b"[truex]"[..],
        &b"[falsey]"[..],
        &b"[nul]"[..],
        &b"[tru]"[..],
        &b"[fals]"[..],
        &b"[null1]"[..],
    ] {
        let index = JsonIndex::build(doc);
        let root = index.root(doc);
        let elem = root.first_child().expect("array element cursor");
        assert!(
            matches!(elem.value(), StandardJson::Error(_)),
            "{:?} must decode to an error, not a bite-sized literal",
            String::from_utf8_lossy(doc)
        );
        assert_eq!(
            elem.text_range(),
            None,
            "{:?} must not report a raw span",
            String::from_utf8_lossy(doc)
        );
    }
}

/// #3035 (guard that decoy literals stay intact): a *valid* keyword must
/// still decode and report its span, and a genuine `nan` still routes to
/// the number path (`special_number_end`'s #2877 ordering kept `null`
/// first) rather than being caught by the new keyword rule.
#[test]
fn test_keyword_decoding_keeps_valid_literals_and_nan_3035() {
    for doc in [&b"[null]"[..], &b"[true]"[..], &b"[false]"[..]] {
        let index = JsonIndex::build(doc);
        let root = index.root(doc);
        let elem = root.first_child().unwrap();
        assert!(!matches!(elem.value(), StandardJson::Error(_)));
        assert!(elem.text_range().is_some());
    }
    // `nan` shares its first byte with `null`; it must stay a number.
    let index = JsonIndex::build(b"[nan]");
    let root = index.root(b"[nan]");
    let elem = root.first_child().unwrap();
    assert!(matches!(elem.value(), StandardJson::Number(_)));
}

/// `string_literal_end` rejects every raw `U+0000`-`U+001F` byte and
/// accepts `0x7F`, which is the exact split real jq draws (its check is
/// on a signed char, so DEL passes). Sweeping the whole range rather
/// than spot-checking TAB is deliberate: a hand-picked matrix would not
/// catch an off-by-one at either boundary, and `0x20`/`0x7F` are the two
/// bytes that prove the rule is "< 0x20" and not "non-printable" (#2878).
#[test]
fn test_string_literal_end_rejects_only_raw_c0_controls_2878() {
    for byte in 0u8..=0x7F {
        let mut doc = Vec::from(*b"\"a");
        doc.push(byte);
        doc.extend_from_slice(b"b\"");
        let got = string_literal_end(&doc, 0);
        if byte < 0x20 {
            assert_eq!(got, None, "raw control byte 0x{byte:02X} must be rejected");
        } else if byte == b'"' || byte == b'\\' {
            // Not a control character: these two end or escape the
            // string rather than sitting in it, so they are not part of
            // this rule and are covered by the tests below.
            continue;
        } else {
            assert_eq!(
                got,
                Some(doc.len()),
                "byte 0x{byte:02X} is not a C0 control and must be accepted"
            );
        }
    }
}

/// The escaped spelling of the same character stays valid -- the rule is
/// about *raw* bytes, so `\\t` (two bytes: backslash, `t`) must still
/// scan, or the fix would break every well-formed document (#2878).
#[test]
fn test_string_literal_end_accepts_escaped_control_characters_2878() {
    // Each of these is one complete string literal, so the answer is
    // always the whole slice -- spelled `.len()` rather than a counted
    // constant so the assertion cannot drift from the literal above it.
    for doc in [
        &br#""a\tb""#[..],
        &br#""a\u0009b""#[..],
        // An escaped quote does not end the string.
        &br#""a\"b""#[..],
    ] {
        assert_eq!(
            string_literal_end(doc, 0),
            Some(doc.len()),
            "{doc:?} is one whole string literal"
        );
    }
}

/// Unterminated strings still return `None` -- the pre-existing contract
/// this function inherited from the scalar loop it replaced. The final
/// case pushes the escape-skip past the end of the buffer, which the
/// SIMD scanner's own past-the-end fast exit has to turn into `None`
/// rather than panicking on an out-of-bounds index (#2878).
#[test]
fn test_string_literal_end_rejects_unterminated_2878() {
    assert_eq!(string_literal_end(b"\"abc", 0), None);
    assert_eq!(string_literal_end(b"\"", 0), None);
    assert_eq!(string_literal_end(br#""abc\"#, 0), None);
}

/// The scan starts at `start`, not at zero, and a control character
/// *before* the string it is asked about is none of its business --
/// pinning that `find_json_escape`'s `start` argument is threaded
/// through rather than dropped (#2878).
#[test]
fn test_string_literal_end_honours_its_start_offset_2878() {
    // The first string holds a raw TAB, so scanning *it* must fail --
    // and scanning from the *second* string must not notice it at all.
    // `start` always indexes an opening quote, never the `[` before it.
    let doc = b"[\"a\tb\", \"ok\"]";
    assert_eq!(string_literal_end(doc, 1), None);
    let second = doc
        .windows(4)
        .position(|w| w == b"\"ok\"")
        .expect("second literal present");
    assert_eq!(string_literal_end(doc, second), Some(second + 4));
}

/// `word_special_mask`'s contract is "lowest set bit is exact": every
/// byte value at every one of the 8 positions, alone, and then with a
/// borrow-provoking neighbour above it (`0x20`, which the `hasless`
/// term flags spuriously only *after* a true hit below it), so the
/// first-hit index never moves (#2963).
#[test]
fn test_word_special_mask_lowest_bit_is_exact_2963() {
    let is_special = |b: u8| b == b'"' || b == b'\\' || b < 0x20;
    for pos in 0..8 {
        for byte in 0u8..=255 {
            let mut w = [b'a'; 8];
            w[pos] = byte;
            let mask = word_special_mask(u64::from_le_bytes(w));
            if is_special(byte) {
                assert_eq!(
                    mask.trailing_zeros() / 8,
                    pos as u32,
                    "0x{byte:02X} at {pos}"
                );
            } else {
                assert_eq!(mask, 0, "0x{byte:02X} at {pos} is not special");
            }
            if is_special(byte) && pos < 7 {
                for above in [0x20u8, 0x21, 0x80, 0xFF, b'"', 0x00] {
                    w[pos + 1] = above;
                    let mask = word_special_mask(u64::from_le_bytes(w));
                    assert_eq!(
                        mask.trailing_zeros() / 8,
                        pos as u32,
                        "0x{byte:02X} at {pos} with 0x{above:02X} above"
                    );
                }
            }
        }
    }
    assert_eq!(word_special_mask(u64::from_le_bytes(*b"abcdefgh")), 0);
    assert_eq!(word_special_mask(u64::from_le_bytes([0xFF; 8])), 0);
    assert_eq!(word_special_mask(u64::from_le_bytes([0x20; 8])), 0);
    assert_eq!(word_special_mask(u64::from_le_bytes([0x80; 8])), 0);
}

/// Independent scalar reference for the tests below -- the pre-#2878
/// loop, with the control-character rule -- kept separate from
/// `next_string_special`'s own probe so a shared bug cannot hide.
fn reference_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            b if b < 0x20 => return None,
            _ => i += 1,
        }
    }
    None
}

/// Every probe length the tests exercise: off, the shipped aarch64
/// value, and one chunk wide. Each runs on every architecture.
fn for_each_probe(mut check: impl FnMut(&str, fn(&[u8], usize) -> Option<usize>)) {
    check("K=0", string_literal_end_probed::<0>);
    check("K=8", string_literal_end_probed::<8>);
    check("K=16", string_literal_end_probed::<16>);
    check("shipped", string_literal_end);
}

/// The probed byte at every offset that matters for an 8-byte probe --
/// the last byte inside it, the first two past it, and the far edge of
/// the SIMD chunk that follows -- and every byte value at each one, so a
/// byte the probe accepts and the chunk rejects (or the reverse, and the
/// word trick's `>= 0x80` bytes in particular) cannot slip between the
/// two (#2963).
#[test]
fn test_string_literal_end_probe_edges_agree_with_reference_2963() {
    for_each_probe(|label, scan| {
        for pos in [1usize, 7, 8, 9, 15, 16, 17, 23, 24, 25, 31, 32, 33] {
            for byte in 0u8..=0xFF {
                let mut doc = vec![b'a'; pos + 40];
                doc[0] = b'"';
                doc[pos] = byte;
                doc[pos + 20] = b'"';
                assert_eq!(
                    scan(&doc, 0),
                    reference_string_end(&doc, 0),
                    "{label}: byte 0x{byte:02X} at offset {pos}"
                );
            }
        }
    });
}

/// Escapes across the probe boundary: a `\` as the probe's last byte so
/// the byte it protects lands on the far side, an escaped quote
/// straddling the boundary, and a `\` as the buffer's last byte inside
/// the window, which must still read as unterminated (#2963).
#[test]
fn test_string_literal_end_probe_boundary_escapes_2963() {
    for_each_probe(|label, scan| {
        for k in [8usize, 16] {
            // `\` on the probe's last byte (index k: the probe starts at
            // 1) protects a `"` on the first byte past it.
            let mut doc = vec![b'a'; k + 8];
            doc[0] = b'"';
            doc[k] = b'\\';
            doc[k + 1] = b'"';
            doc[k + 7] = b'"';
            assert_eq!(scan(&doc, 0), Some(k + 8), "{label}: escape at {k}");
            assert_eq!(scan(&doc, 0), reference_string_end(&doc, 0), "{label}");
            // A `\` at k+1 with the protected `"` at k+2 straddles the
            // boundary from the other side.
            let mut doc = vec![b'a'; k + 10];
            doc[0] = b'"';
            doc[k + 1] = b'\\';
            doc[k + 2] = b'"';
            doc[k + 9] = b'"';
            assert_eq!(scan(&doc, 0), Some(k + 10), "{label}: escape at {}", k + 1);
            // `\` as the final byte, inside the window.
            let mut doc = vec![b'a'; k / 2];
            doc[0] = b'"';
            doc[k / 2 - 1] = b'\\';
            assert_eq!(scan(&doc, 0), None, "{label}: trailing escape");
        }
    });
}

/// Buffers shorter than the probe: an unterminated string, a `start`
/// within the probe's reach of the end, and a `start` that is the last
/// byte. The probe must stop at the buffer's end, never read past it
/// (#2963).
#[test]
fn test_string_literal_end_probe_stops_at_buffer_end_2963() {
    for_each_probe(|label, scan| {
        assert_eq!(scan(b"\"abc", 0), None, "{label}");
        assert_eq!(scan(b"\"", 0), None, "{label}");
        assert_eq!(scan(b"\"ab\"", 0), Some(4), "{label}");
        let doc = b"[1234567890, \"xy\"]";
        let start = doc.len() - 5;
        assert_eq!(scan(doc, start), Some(doc.len() - 1), "{label}");
        assert_eq!(
            scan(doc, doc.len() - 2),
            None,
            "{label}: opening quote last"
        );
    });
}

/// Randomised agreement with the scalar reference over strings of 0-80
/// bytes drawn from the bytes that matter (`"`, `\`, the control
/// boundary, DEL, and two non-ASCII bytes), at random start offsets so
/// the probe window lands at every alignment (#2963).
#[test]
fn test_string_literal_end_probe_matches_reference_randomised_2963() {
    const ALPHABET: [u8; 9] = [b'a', b'"', b'\\', 0x00, 0x1F, 0x20, 0x7F, 0x80, 0xFF];
    let mut state = 0x2963_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..4000 {
        let lead = (next() % 40) as usize;
        let len = (next() % 81) as usize;
        let mut doc = Vec::with_capacity(lead + len + 2);
        doc.extend(core::iter::repeat_n(b'a', lead));
        doc.push(b'"');
        for _ in 0..len {
            // Weight towards plain bytes so many strings are long and
            // reach the chunk behind the probe.
            doc.push(if next() % 4 != 0 {
                b'a'
            } else {
                ALPHABET[(next() % 9) as usize]
            });
        }
        if next() % 4 != 0 {
            doc.push(b'"');
        }
        let want = reference_string_end(&doc, lead);
        for_each_probe(|label, scan| {
            assert_eq!(scan(&doc, lead), want, "{label}: {doc:?} from {lead}");
        });
    }
}

/// The byte-at-a-time container walk `container_end` replaced (#4177),
/// verbatim apart from the call it makes: the independent oracle the block
/// walk is swept against.
fn container_end_bytewise_reference(bytes: &[u8], pos: usize) -> Option<usize> {
    let open = bytes[pos];
    let close = if open == b'{' { b'}' } else { b']' };
    let mut depth = 1;
    let mut i = pos + 1;
    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'"' => {
                i = string_literal_end(bytes, i)?;
                continue;
            }
            c if c == open => depth += 1,
            c if c == close => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    if depth == 0 {
        Some(i)
    } else {
        None
    }
}

/// A string made of the container's own brackets (every byte a hit in the
/// first single-mask version, #4177) ends where its closing quote does.
#[test]
fn test_container_end_ignores_brackets_inside_strings_4177() {
    for n in [1usize, 31, 32, 33, 63, 64, 65, 200] {
        let obj = format!("{{\"a\":\"{}\"}}", "{}".repeat(n));
        let arr = format!("[\"{}\", \"]\"]", "[]".repeat(n));
        for doc in [obj, arr] {
            let end = doc.len();
            let mut padded = doc.clone().into_bytes();
            padded.extend_from_slice(b"}]}]");
            assert_eq!(container_end(&padded, 0), Some(end), "{doc}");
            assert_eq!(container_end_bytewise_reference(&padded, 0), Some(end));
        }
    }
}

#[test]
fn test_container_end_refuses_a_start_that_is_not_an_opener_4177() {
    assert_eq!(container_end(b"", 0), None);
    assert_eq!(container_end(b"{}", 2), None);
    assert_eq!(container_end(b"a]", 0), None);
    assert_eq!(container_end(b"\"{}\"", 0), None);
}

#[test]
fn test_container_end_known_shapes_4177() {
    let cases: &[(&[u8], Option<usize>)] = &[
        (b"{}", Some(2)),
        (b"[]", Some(2)),
        (b"{} trailing", Some(2)),
        (br#"{"a":1}"#, Some(7)),
        (br#"{"a":{"b":[1,2]}}x"#, Some(17)),
        // Only this container's own pair moves the depth.
        (b"{]}", Some(3)),
        (b"[}]", Some(3)),
        (b"{{}", None),
        (b"[[]", None),
        // Brackets inside a string do not count.
        (br#"{"a":"}"}"#, Some(9)),
        (br#"["]"]"#, Some(5)),
        // An escaped quote does not end the string; an escaped backslash does not escape.
        (br#"{"a":"\"}"}"#, Some(11)),
        (br#"{"a":"\\"}"#, Some(10)),
        // A byte after `\` is skipped whatever it is -- even a control byte.
        (b"{\"a\":\"\\\t\"}", Some(10)),
        // A raw control character rejects the string, and so the container.
        (b"{\"a\":\"\t\"}", None),
        (b"{\"a\":\"\n\"}", None),
        // DEL is accepted, a control byte outside a string is whitespace.
        (b"{\"a\":\"\x7f\"}", Some(9)),
        (b"{\n\t\r\"a\" :\n 1}", Some(13)),
        (b"{\"a\":1\x00}", Some(8)),
        // Unterminated string / container / dangling backslash.
        (br#"{"a":"b"#, None),
        (br#"{"a":1"#, None),
        (br#"{"a":"b\"#, None),
        (b"{", None),
    ];
    for (doc, want) in cases {
        assert_eq!(
            container_end(doc, 0),
            *want,
            "{:?}",
            String::from_utf8_lossy(doc)
        );
        assert_eq!(
            container_end_bytewise_reference(doc, 0),
            *want,
            "reference disagrees with the pinned answer for {:?}",
            String::from_utf8_lossy(doc)
        );
    }
}

/// The block edges are the off-by-one sites: a `\` as the last byte of a
/// block (its skip carries into the next), a string spanning blocks, a close
/// on the last byte of a block and on the first of the next, and a partial
/// tail.
#[test]
fn test_container_end_block_edges_4177() {
    for pad in 0..140usize {
        for body in [
            &br#"{"k":"v"}"#[..],
            br#"{"k":"a\"b"}"#,
            br#"{"k":"\\"}"#,
            br#"{"k":"}\\}"}"#,
            b"{\"k\":\"\t\"}",
            br#"{"k":[1,{"a":"]"}]}"#,
            b"[]",
            br#"["\\"]"#,
        ] {
            // Leading filler is whitespace inside a container so the walk
            // starts at byte 0 and the interesting bytes land at `pad`.
            let open = body[0];
            let mut doc = vec![open];
            doc.extend(core::iter::repeat_n(b' ', pad));
            doc.extend_from_slice(&body[1..]);
            for extra in [0usize, 1, 63, 64, 65] {
                let mut d = doc.clone();
                d.extend(core::iter::repeat_n(b'x', extra));
                assert_eq!(
                    container_end(&d, 0),
                    container_end_bytewise_reference(&d, 0),
                    "pad {pad} extra {extra} body {:?}",
                    String::from_utf8_lossy(body)
                );
                // Truncated at every length near the container's end and
                // inside the filler after it: the unterminated and
                // partial-tail answers.
                for cut in doc.len().saturating_sub(3).max(1)..=d.len() {
                    assert_eq!(
                        container_end(&d[..cut], 0),
                        container_end_bytewise_reference(&d[..cut], 0),
                        "cut {cut} pad {pad} extra {extra} body {:?}",
                        String::from_utf8_lossy(body)
                    );
                }
            }
        }
    }
}

/// Seeded random documents over an alphabet made of the walk's own
/// decision bytes, started at a random offset (so containers begin at every
/// alignment) and inside a prefix that is itself arbitrary.
#[test]
fn test_container_end_matches_bytewise_reference_randomised_4177() {
    const ALPHABET: &[u8] = b"{}[]\"\\ab :,\t\n\x7f\x01\xc3\xa9";
    let mut state = 0x4177_4177_4177_4177u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..40_000 {
        let lead = (next() % 70) as usize;
        let len = (next() % 220) as usize;
        let mut doc: Vec<u8> = (0..lead).map(|_| b'a' + (next() % 26) as u8).collect();
        doc.push(if next() % 2 == 0 { b'{' } else { b'[' });
        // Sparse rounds are mostly plain bytes (long runs between hits),
        // dense ones are all decision bytes.
        let sparse = round % 2 == 0;
        for _ in 0..len {
            let r = next();
            doc.push(if sparse && r % 6 != 0 {
                b'a'
            } else {
                ALPHABET[(r >> 8) as usize % ALPHABET.len()]
            });
        }
        assert_eq!(
            container_end(&doc, lead),
            container_end_bytewise_reference(&doc, lead),
            "round {round}: {doc:?} from {lead}"
        );
    }
}

/// A well-formed nested document with a long tail after it: the walk must
/// stop at the matching close, not scan on, and report the same end the
/// byte loop did.
#[test]
fn test_container_end_stops_at_the_matching_close_4177() {
    let mut doc =
        br#"{"users":[{"name":"a\"b","tags":["x","}"],"n":1.5},{"name":"c"}],"ok":true}"#.to_vec();
    let end = doc.len();
    doc.extend_from_slice(br#"{"next":"}}}}"}"#);
    assert_eq!(container_end(&doc, 0), Some(end));
    assert_eq!(container_end_bytewise_reference(&doc, 0), Some(end));
    assert_eq!(container_end(&doc, end), Some(doc.len()));
}

/// Companion to the test above: `nested_number_span` -- unlike
/// `number_literal_end` -- absorbs the same dangling exponent marker
/// into one span rather than rejecting it, by design (#966, #1218).
#[test]
fn test_nested_number_span_absorbs_dangling_exponent_marker_1218() {
    assert_eq!(nested_number_span(b"5e", 0), 2);
    assert_eq!(nested_number_span(b"1E", 0), 2);
}

/// #2902: a reindexed computed float arrives here as the bridge's token,
/// which the scanner captures whole and `as_f64` decodes, while
/// `as_i64` and `number_literal()` both refuse it -- so a materializer
/// that tries the literal first (`to_owned_at_depth`) still ends on a
/// bare `Float`, never a `NumberLiteral` carrying the token's text. The
/// tokens come from the encoder itself: this pins the plumbing, not the
/// spelling (`validate.rs`'s own tests pin that).
#[test]
fn json_number_decodes_the_computed_float_token_2902() {
    for f in [
        1.0,
        2e16,
        -0.5,
        0.0,
        -0.0,
        5e-324,
        f64::MAX,
        1e300,
        0.1 + 0.2,
    ] {
        let token = crate::json::validate::computed_float_token(f);
        let json = format!("[{token}]");
        let bytes = json.as_bytes();
        assert_eq!(nested_number_span(bytes, 1), 1 + token.len());
        // Bridge text: the only index the token decodes under (#3034).
        let index = JsonIndex::build_reindex(bytes);
        let root = index.root(bytes);
        let StandardJson::Array(mut items) = root.value() else {
            panic!("expected an array");
        };
        let StandardJson::Number(n) = items.next().expect("one element") else {
            panic!("expected a number");
        };
        assert_eq!(n.raw_bytes(), token.as_bytes());
        assert_eq!(n.as_f64().map(f64::to_bits), Ok(f64::to_bits(f)), "{token}");
        assert_eq!(n.as_i64(), Err(JsonError::InvalidNumber), "{token}");
        let number: StandardJson<'_, Vec<u64>> = StandardJson::Number(n);
        assert_eq!(number.number_literal(), None, "{token}");
    }
}

/// #7315: JSON's `valid_number_text` override answers what the trait default would: the raw
/// span when it is an RFC 8259 number, `None` for every other span (lenient spellings, bridge
/// tokens, bytes that are not UTF-8) and every non-number. The two definitions are kept apart
/// only so JSON can skip a UTF-8 pass; this is the test that they agree.
#[test]
fn valid_number_text_is_number_text_filtered_by_is_valid_number_7315() {
    let mut docs: Vec<Vec<u8>> = [
        "0",
        "-0",
        "1.0",
        "-1.5e-3",
        "1e1000",
        "-1E+400",
        "123456789012345678901234",
        "0.30000000000000004",
        "007",
        "-007.5",
        ".5",
        "-.5",
        "5.",
        "1e",
        "1.e5",
        "+1",
        "0x10",
        "\"12\"",
        "null",
        "true",
        "[]",
        "{}",
    ]
    .iter()
    .map(|t| format!("[{t}]").into_bytes())
    .collect();
    docs.push(
        format!(
            "[{}]",
            crate::json::validate::computed_float_token(0.1 + 0.2)
        )
        .into_bytes(),
    );
    docs.push(b"[1\xff]".to_vec());
    docs.push(b"[\xff1]".to_vec());
    docs.push(b"[-\xc3\xa9]".to_vec());
    let (mut valid, mut refused_numbers) = (0usize, 0usize);
    for bytes in &docs {
        for index in [JsonIndex::build(bytes), JsonIndex::build_reindex(bytes)] {
            let root = index.root(bytes);
            let StandardJson::Array(items) = root.value() else {
                panic!("expected an array: {:?}", String::from_utf8_lossy(bytes));
            };
            for value in items {
                let expected = value
                    .number_text()
                    .filter(|text| crate::json::validate::is_valid_number(text.as_bytes()));
                assert_eq!(
                    value.valid_number_text(),
                    expected,
                    "{:?}",
                    String::from_utf8_lossy(bytes)
                );
                if expected.is_some() {
                    valid += 1;
                } else if value.number_text().is_some() {
                    refused_numbers += 1;
                }
            }
        }
    }
    // Both answers are exercised: valid spans, and number spans the grammar refuses.
    assert!(
        valid >= 14 && refused_numbers >= 8,
        "{valid} valid, {refused_numbers} refused"
    );
}

/// #6275: a computed integer's token is one `Number` span the bridge's index decodes to the
/// `i64` it names (`bridge_computed_int`) and to that value as a double (`bridge_value`,
/// `as_f64`), while `as_i64` and `number_literal()` refuse it. A document holding the same
/// bytes reads none of it, and a float token is no integer.
#[test]
fn json_number_decodes_the_computed_int_token_6275() {
    for n in [
        0i64,
        1,
        -1,
        7,
        -7,
        1000,
        1 << 53,
        -(1 << 53),
        i64::MAX,
        i64::MIN,
    ] {
        let token = crate::json::validate::computed_int_token(n);
        let json = format!("[{token}]");
        let bytes = json.as_bytes();
        assert_eq!(nested_number_span(bytes, 1), 1 + token.len());
        let index = JsonIndex::build_reindex(bytes);
        let root = index.root(bytes);
        let StandardJson::Array(mut items) = root.value() else {
            panic!("expected an array");
        };
        let StandardJson::Number(number) = items.next().expect("one element") else {
            panic!("expected a number");
        };
        assert_eq!(number.raw_bytes(), token.as_bytes());
        assert_eq!(number.bridge_computed_int(), Some(n), "{token}");
        assert_eq!(number.bridge_computed_float(), None, "{token}");
        assert_eq!(number.bridge_value(), Some(n as f64), "{token}");
        assert_eq!(number.as_f64(), Ok(n as f64), "{token}");
        assert_eq!(number.as_i64(), Err(JsonError::InvalidNumber), "{token}");
        let value: StandardJson<'_, Vec<u64>> = StandardJson::Number(number);
        assert_eq!(value.number_literal(), None, "{token}");
        assert_eq!(
            DocumentValue::bridge_computed_int(&value),
            Some(n),
            "{token}"
        );

        // The same bytes in a user document are no number at all (#3034).
        let document = JsonIndex::build(bytes);
        let root = document.root(bytes);
        let StandardJson::Array(mut items) = root.value() else {
            panic!("expected an array");
        };
        assert!(
            !matches!(items.next(), Some(StandardJson::Number(_))),
            "{token}"
        );
    }
    // A computed float's token is no integer, whatever it spells.
    let token = crate::json::validate::computed_float_token(2.0);
    let json = format!("[{token}]");
    let bytes = json.as_bytes();
    let index = JsonIndex::build_reindex(bytes);
    let root = index.root(bytes);
    let StandardJson::Array(mut items) = root.value() else {
        panic!("expected an array");
    };
    let StandardJson::Number(number) = items.next().expect("one element") else {
        panic!("expected a number");
    };
    assert_eq!(number.bridge_computed_int(), None);
    assert_eq!(number.bridge_computed_float(), Some(2.0));
}

/// #2802: the spelling token is one `Number` span the bridge's index decodes to its text
/// (`bridge_spelling`, `number_literal`), which has no numeric value and no document
/// address; a document spelling the same bytes decodes nothing and is no number (#3034).
#[test]
fn json_number_decodes_the_spelling_token_2802() {
    for spelling in ["~", "True", "0x1f", "+2.0", ".5", "007", "日本"] {
        let token = crate::json::validate::spelling_token(spelling);
        let json = format!("[{token}]");
        let bytes = json.as_bytes();
        assert_eq!(nested_number_span(bytes, 1), 1 + token.len());
        let index = JsonIndex::build_reindex(bytes);
        let root = index.root(bytes);
        let StandardJson::Array(mut items) = root.value() else {
            panic!("expected an array");
        };
        let StandardJson::Number(n) = items.next().expect("one element") else {
            panic!("expected a number");
        };
        assert_eq!(n.bridge_spelling().as_deref(), Some(spelling), "{token}");
        assert_eq!(n.bridge_value(), None, "{token}");
        assert_eq!(n.bridge_nonfinite(), None, "{token}");
        assert_eq!(n.bridge_nonfinite_literal(), None, "{token}");
        assert_eq!(n.token_address(), None, "{token}");
        // The number a spelled integer or float names, and nothing for a spelling that is no
        // number (#2802, #1356).
        let named = match crate::yaml::resolve_plain(spelling) {
            crate::yaml::ResolvedScalar::Int(i) => Some(i),
            _ => None,
        };
        let named_float = match spelling {
            "+2.0" => Some(2.0),
            ".5" => Some(0.5),
            _ => named.map(|i| i as f64),
        };
        assert_eq!(n.as_i64().ok(), named, "{token}");
        assert_eq!(n.as_f64().ok(), named_float, "{token}");
        let number: StandardJson<'_, Vec<u64>> = StandardJson::Number(n);
        assert_eq!(
            number.number_literal().as_deref(),
            Some(spelling),
            "{token}"
        );

        let user_index = JsonIndex::build(bytes);
        assert!(
            matches!(
                user_index
                    .root(bytes)
                    .first_child()
                    .expect("one child")
                    .value(),
                StandardJson::Error(MALFORMED_NUMBER)
            ),
            "{token} as a document"
        );
    }
}

/// #2877: every spelling jq 1.7.1 reads as a number, nested inside a
/// container, is one `Number` node here -- `value()`, `text_range()`
/// and `raw_bytes()` agree on its span, `as_f64` gives jq's value, and
/// `number_literal()` keeps only a spelling JSON can carry (unsigned).
/// Each row's value column was captured live (`printf '[%s]' | jq -c
/// '.[0] | [., type, isnan, isinfinite]'`).
#[test]
fn nested_jq_number_spellings_resolve_to_one_number_node_2877() {
    // (token, expected f64 or None for NaN, expected `number_literal()`)
    let rows: &[(&str, Option<f64>, Option<&str>)] = &[
        ("nan", None, None),
        ("NaN", None, None),
        ("-nan", None, None),
        ("+nan", None, None),
        ("nan0", None, None),
        ("sNaN0", None, None),
        ("inf", Some(f64::INFINITY), None),
        ("Infinity", Some(f64::INFINITY), None),
        ("iNfInItY", Some(f64::INFINITY), None),
        ("+inf", Some(f64::INFINITY), None),
        ("-inf", Some(f64::NEG_INFINITY), None),
        ("-Infinity", Some(f64::NEG_INFINITY), None),
        ("+1", Some(1.0), Some("1")),
        ("+0", Some(0.0), Some("0")),
        ("+01", Some(1.0), Some("01")),
        ("+.5", Some(0.5), Some(".5")),
        ("+1.500", Some(1.5), Some("1.500")),
        ("+1e400", Some(f64::INFINITY), Some("1e400")),
        ("+007.e5", Some(7e5), Some("007.e5")),
        ("+1.e5", Some(1e5), Some("1.e5")),
    ];
    for (token, value, literal) in rows {
        for (doc, start) in [
            (format!("[{token}]"), 1),
            (format!("[{token},2]"), 1),
            (format!("[0,{token}]"), 3),
            (format!(r#"{{"a":{token}}}"#), 5),
        ] {
            let bytes = doc.as_bytes();
            let index = JsonIndex::build(bytes);
            let root = index.root(bytes);
            let cursor = document_order_cursors(root)
                .into_iter()
                .find(|c| c.text_position() == Some(start))
                .unwrap_or_else(|| panic!("no node at {start} in {doc}"));
            let StandardJson::Number(n) = cursor.value() else {
                panic!(
                    "{doc}: expected a Number at {start}, got {:?}",
                    cursor.value() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the failure message for the assertion this #2877 test exists to make"
                );
            };
            assert_eq!(n.raw_bytes(), token.as_bytes(), "{doc}");
            assert_eq!(
                cursor.text_range(),
                Some((start, start + token.len())),
                "{doc}"
            );
            match value {
                None => assert!(n.as_f64().is_ok_and(f64::is_nan), "{doc}"),
                Some(v) => assert_eq!(n.as_f64(), Ok(*v), "{doc}"),
            }
            let number: StandardJson<'_, Vec<u64>> = StandardJson::Number(n);
            assert_eq!(
                number.number_literal().as_deref(),
                *literal,
                "{doc}: number_literal"
            );
        }
    }
}

/// #2877: a word that is not one of decNumber's, and a `+` before
/// anything but a digit, `.` or such a word, stay in the dispatchers'
/// error arms -- they do not become `null` the way a malformed
/// number-*shaped* span does (#966), because #966's precedent covers
/// digits only. The whole scalar run has to validate: `nan1.5` is one
/// node to the index and `Invalid numeric literal` to jq, and reading a
/// valid prefix out of it would fabricate a NaN. `nullx`/`truex` are
/// deliberately absent -- that prefix match is #3035's, not this
/// issue's.
#[test]
fn non_decnumber_words_and_bare_plus_stay_errors_2877() {
    for token in [
        "nana",
        "nanx",
        "nan.",
        "nan1.5",
        "nan1e3",
        "nan-1",
        "nan(1)",
        "nane5",
        "qnan",
        "ssnan",
        "nA",
        "Nope",
        "infin",
        "infinit",
        "Infinite",
        "infinity1",
        "inf1",
        "sinf",
        "infx",
        "infinityx",
        "snan.",
        "+",
        "+x",
        "+e5",
        "+nanx",
        "+infx",
        "iu",
        "s",
        "S1",
    ] {
        for doc in [
            format!("[{token}]"),
            format!("[{token},2]"),
            format!(r#"{{"a":{token}}}"#),
        ] {
            let bytes = doc.as_bytes();
            let index = JsonIndex::build(bytes);
            let root = index.root(bytes);
            let child = root.first_child().expect("one child");
            let child = if doc.starts_with('{') {
                child.next_sibling().expect("the value after the key")
            } else {
                child
            };
            assert!(
                matches!(child.value(), StandardJson::Error(_)),
                "{doc}: expected Error, got {:?}",
                child.value() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the failure message for the assertion this #2877 test exists to make"
            );
            assert_eq!(child.text_range(), None, "{doc}: text_range");
        }
    }
    // `-` before a word is a run jq reads as one token (`-nope`, `+x`),
    // so the span is the whole run, not the sign alone (#5654); it is
    // not a number either way, so every decoder refuses it.
    assert_eq!(nested_number_span(b"[-nope]", 1), 6);
    assert_eq!(nested_number_span(b"[+x]", 1), 3);
    // A number with a byte glued on is one token too (#5654).
    assert_eq!(nested_number_span(b"[0x1,2]", 1), 4);
    assert_eq!(nested_number_span(b"[12x3]", 1), 5);
    assert_eq!(nested_number_span(b"[0.0x1]", 1), 6);
    assert_eq!(strict_number_end(b"0x1,", 0), None);
    assert_eq!(strict_number_end(b"12,", 0), Some(2));
    assert_eq!(strict_number_end(b"12", 0), Some(2));
    assert_eq!(scan_canonical_number(b"12x3", 0), None);
    assert_eq!(scan_canonical_number(b"12 ", 0), Some(2));
    // ... while a valid signed word is the whole word.
    assert_eq!(nested_number_span(b"[-inf]", 1), 5);
    assert_eq!(nested_number_span(b"[+nan]", 1), 5);
    assert_eq!(nested_number_span(b"[sNaN0,1]", 1), 6);
    // A `+digit` span is exactly what the greedy class already gave.
    assert_eq!(nested_number_span(b"[+1.2.3]", 1), 7);
    assert_eq!(nested_number_span(b"[+1e0e0]", 1), 7);
}

/// #2877: the top-level splitter's own question. `number_literal_end`
/// peels `+` like `-`; `jq_number_token_end` adds the words, ending them
/// where jq's literal scanner does (whitespace, `"`, `[{,:]}`), and
/// refuses a token that is neither grammar so the splitter errors
/// (#1171) instead of truncating.
#[test]
fn jq_number_token_end_reads_both_grammars_2877() {
    assert_eq!(number_literal_end(b"+1", 0), Some(2));
    assert_eq!(number_literal_end(b"+.5e3", 0), Some(5));
    assert_eq!(number_literal_end(b"+1.500 ", 0), Some(6));
    for bad in [&b"+"[..], b"+-1", b"++1", b"+e5", b"+x", b"+nan"] {
        assert_eq!(number_literal_end(bad, 0), None, "{bad:?}");
    }
    for (text, end) in [
        (&b"nan"[..], 3),
        (b"nan 1", 3),
        (b"nan\n", 3),
        (b"NaN0,", 4),
        (b"sNaN0]", 5),
        (b"-Infinity}", 9),
        (b"+inf\"", 4),
        (b"inf:", 3),
        (b"+1.500", 6),
        (b"-.5", 3),
        (b"007", 3),
    ] {
        assert_eq!(jq_number_token_end(text, 0), Some(end), "{text:?}");
    }
    for bad in [
        &b"nanx"[..],
        b"nan1.5",
        b"nan(1)",
        b"nan-1",
        b"infinity1",
        b"inf1",
        b"nul",
        b"n",
        b"+",
        b"+-1",
        b"-",
        b"-nope",
        b"1e",
    ] {
        assert_eq!(jq_number_token_end(bad, 0), None, "{bad:?}");
    }
}

/// #2877: `as_f64` is the funnel every cursor-level reader uses, so it
/// has to read what `from_number_bytes` reads -- the reindex bridge's
/// NaN/infinity tokens included, now that the `--slurp`/`--seq` input
/// path writes them (`OwnedValue::to_json_input_bridge`).
#[test]
fn json_number_as_f64_decodes_the_bridge_nonfinite_tokens_2877() {
    // The tokens come from the encoder itself, as the #2902 test above
    // does: this pins the plumbing, not the spelling.
    for (f, expected) in [
        (f64::NAN, None),
        (f64::INFINITY, Some(f64::INFINITY)),
        (f64::NEG_INFINITY, Some(f64::NEG_INFINITY)),
    ] {
        let token = crate::jq::OwnedValue::Float(f).to_json_input_bridge();
        assert!(
            token.parse::<f64>().is_err(),
            "the bridge token must not be an ordinary number: {token}"
        );
        let json = format!("[{token}]");
        let bytes = json.as_bytes();
        // Bridge text: the only index the token decodes under (#3034).
        let index = JsonIndex::build_reindex(bytes);
        let root = index.root(bytes);
        let StandardJson::Number(n) = root.first_child().expect("one child").value() else {
            panic!("expected a number"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the failure message for the assertion this #2877 test exists to make"
        };
        match expected {
            None => assert!(n.as_f64().is_ok_and(f64::is_nan), "{token}"),
            Some(v) => assert_eq!(n.as_f64(), Ok(v), "{token}"),
        }
    }
}

/// #9106: a spelled null or boolean token is a `Spelled` value under the bridge index, reads as
/// what it resolves to, and prints as JSON; in a user document it is a malformed number.
#[test]
fn a_spelled_scalar_decodes_only_under_the_bridge_index_9106() {
    use crate::jq::ScalarKind;
    for (kind, text, json) in [
        (ScalarKind::Null, "~", "null"),
        (ScalarKind::Null, "", "null"),
        (ScalarKind::True, "True", "true"),
        (ScalarKind::False, "FALSE", "false"),
        (ScalarKind::True, "yes", "true"),
        (ScalarKind::False, "OFF", "false"),
    ] {
        let token = crate::json::validate::scalar_spelling_token(kind, text).expect("a token");
        let doc = format!("[{token},7]");
        let bytes = doc.as_bytes();
        let index = JsonIndex::build_reindex(bytes);
        let cursor = index.root(bytes).first_child().expect("one child");
        let value = cursor.value();
        assert!(
            matches!(value, StandardJson::Spelled(k, t) if k == kind && t == text),
            "{token}"
        );
        assert_eq!(DocumentValue::is_null(&value), kind == ScalarKind::Null);
        assert_eq!(DocumentValue::as_bool(&value), kind.as_bool());
        assert_eq!(
            value.null_spelling(),
            (kind == ScalarKind::Null).then_some(text)
        );
        assert_eq!(value.is_truthy(), kind == ScalarKind::True);
        assert_eq!(DocumentCursor::is_falsy(&cursor), kind != ScalarKind::True);
        assert_eq!(DocumentValue::type_name(&value), kind.type_name());
        assert_eq!(kind.canonical_text(), json);
        assert_eq!(
            scalar_end_pos(1, &value),
            Some(1 + token.len()),
            "{token} is one token"
        );

        let user = JsonIndex::build(bytes);
        assert!(matches!(
            user.root(bytes).first_child().expect("one child").value(),
            StandardJson::Error(MALFORMED_NUMBER)
        ));
    }
}

/// #3034: the bridge's number tokens decode only under the index built
/// over bridge text. The same bytes in a user document are an ordinary
/// malformed span, read like their neighbour spellings (`9e999e998`,
/// `1e0e1`): since #3222 that is an `Error` value, not a `Number` any
/// reader could take a value out of.
#[test]
fn bridge_tokens_decode_only_under_the_bridge_index_3034() {
    let tokens = [
        crate::jq::OwnedValue::Float(f64::NAN).to_json_input_bridge(),
        crate::jq::OwnedValue::Float(f64::INFINITY).to_json_input_bridge(),
        crate::jq::OwnedValue::Float(f64::NEG_INFINITY).to_json_input_bridge(),
        crate::json::validate::computed_float_token(1.0),
        crate::json::validate::computed_float_token(-2.5),
    ];
    for token in &tokens {
        let json = format!("[{token}]");
        let bytes = json.as_bytes();
        let bridge_index = JsonIndex::build_reindex(bytes);
        let value = bridge_index
            .root(bytes)
            .first_child()
            .expect("one child")
            .value();
        let StandardJson::Number(n) = value else {
            panic!("expected a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion this #3034 test exists to make"
        };
        assert!(
            n.bridge_value().is_some(),
            "{token} must decode as bridge text"
        );
        assert!(n.as_f64().is_ok(), "{token} must decode as bridge text");
        let user_index = JsonIndex::build(bytes);
        assert!(
            matches!(
                user_index
                    .root(bytes)
                    .first_child()
                    .expect("one child")
                    .value(),
                StandardJson::Error(MALFORMED_NUMBER)
            ),
            "{token} in a user document is a malformed number"
        );
    }
    // Not everything outside `[0-9.eE+-]` is a token: decNumber's words
    // are user text and read the same under either index (#2877).
    for word in ["nan", "-Infinity"] {
        let json = format!("[{word}]");
        let bytes = json.as_bytes();
        for index in [JsonIndex::build(bytes), JsonIndex::build_reindex(bytes)] {
            let StandardJson::Number(n) =
                index.root(bytes).first_child().expect("one child").value()
            else {
                panic!("expected a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion this #3034 test exists to make"
            };
            assert!(n.as_f64().is_ok(), "{word}");
            assert_eq!(n.bridge_value(), None, "{word}");
        }
    }
}

/// #3222: a nested span that is not a number jq reads is an `Error`
/// value, so every route that reads it raises, rather than a `Number`
/// the funnels read as `null` and `type` as `"number"` (#966). Its
/// siblings are untouched, and every lenient spelling jq accepts is
/// still a `Number`.
#[test]
fn malformed_nested_number_is_an_error_value_3222() {
    for span in [
        "1.2.3",
        "1ee5",
        "1-2",
        "9e999e998",
        "+1.2.3",
        "-",
        "1e",
        "1.5e+",
    ] {
        for json in [format!("[{span},2]"), format!("{{\"a\":{span},\"b\":2}}")] {
            let bytes = json.as_bytes();
            let index = JsonIndex::build(bytes);
            let first = index.root(bytes).first_child().expect("a child");
            let value = if json.starts_with('{') {
                first.next_sibling().expect("a value").value()
            } else {
                first.value()
            };
            assert!(
                matches!(value, StandardJson::Error(MALFORMED_NUMBER)),
                "{json}: {value:?}"
            );
        }
    }
    for span in [
        "1",
        "-0",
        "007",
        "1.500",
        ".5",
        "-.5",
        "1.",
        "1.e5",
        "+1",
        "+.5",
        "nan",
        "-Infinity",
    ] {
        let json = format!("[{span},2]");
        let bytes = json.as_bytes();
        let index = JsonIndex::build(bytes);
        let value = index.root(bytes).first_child().expect("a child").value();
        assert!(
            matches!(value, StandardJson::Number(_)),
            "{json}: {value:?}"
        );
    }
}

/// #3222: `strict_number_end` is `JsonCursor::number_at`'s shortcut,
/// taken without the greedy span. It may only ever accept a span the
/// full decision also accepts, and the end it reports must be the one
/// the greedy span finds, since `raw_bytes` trusts it. Every string over
/// the greedy class up to five bytes, followed by a delimiter.
#[test]
fn strict_number_fast_path_implies_the_full_decision_3222() {
    const CLASS: &[u8] = b"019.eE+-";
    let mut frontier: Vec<Vec<u8>> = vec![Vec::new()];
    for _ in 0..5 {
        let mut next = Vec::new();
        for prefix in &frontier {
            for &b in CLASS {
                let mut span = prefix.clone();
                span.push(b);
                let mut text = span.clone();
                text.push(b',');
                if let Some(end) = strict_number_end(&text, 0) {
                    assert_eq!(end, span.len(), "{:?}", String::from_utf8_lossy(&span));
                    assert_eq!(
                        nested_number_span(&text, 0),
                        span.len(),
                        "{:?}",
                        String::from_utf8_lossy(&span) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #3222 sweep's own assertion, only evaluated if the assert's own condition is false (#3222)"
                    );
                    assert!(
                        crate::json::validate::number_span_decodes(&span),
                        "{:?}",
                        String::from_utf8_lossy(&span) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- see the assert_eq! format argument above, same sweep (#3222)"
                    );
                }
                next.push(span);
            }
        }
        frontier = next;
    }
}

/// #2072 step 1: the `'static` handle round-trips on *every* node of a
/// nested document -- the root object, nested arrays and objects, and
/// each scalar leaf -- and re-basing from an unrelated cursor of the
/// same document (the root) lands on the same node as re-basing from the
/// cursor itself. That second half is the whole point of the handle: the
/// AST that will store one has long since lost the cursor it came from,
/// and can only offer whatever cursor is ambient at the point of use.
#[test]
fn node_id_round_trips_for_every_node_2072() {
    let json: &[u8] = br#"{"a":[1,2,{"b":null}],"c":{"d":"e","f":[true,false]},"g":[],"h":{}}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let cursors = document_order_cursors(root);
    assert!(
        cursors.len() > 10,
        "the fixture must be big enough to be worth walking, got {}",
        cursors.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
    );

    for c in &cursors {
        let id = c.node_id();
        let back = c
            .at_node_id(id)
            .expect("a node's own id always names a node in its own document");
        assert!(
            back.same_node(c),
            "id {id} re-resolved to bp {} instead of {}",
            back.node_id(), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
            id
        );
        assert_eq!(back.node_id(), id, "the round trip must be idempotent");

        let from_root = root
            .at_node_id(id)
            .expect("any cursor of the document rebases the same id");
        assert!(
            from_root.same_node(c),
            "rebasing id {id} from the root landed elsewhere"
        );
    }

    // Distinct nodes must get distinct ids, or `same_node` and equality
    // of ids would not be the same relation.
    let mut ids: Vec<usize> = cursors.iter().map(DocumentCursor::node_id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), cursors.len(), "two distinct nodes shared an id");
}

/// #2072 step 1: an id that does not name a node -- a *closing*
/// parenthesis, or anything past the end of the BP vector -- is `None`,
/// never a cursor onto some neighbouring node. Every open position, by
/// contrast, is a real node, which is why one `is_open` check is the
/// whole implementation.
#[test]
fn at_node_id_rejects_closing_and_out_of_range_ids_2072() {
    let json: &[u8] = br#"{"a":[1,2],"b":"c"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let bp = index.bp();

    let mut closes = 0usize;
    let mut opens = 0usize;
    for id in 0..bp.len() {
        match root.at_node_id(id) {
            Some(c) => {
                assert!(bp.is_open(id), "position {id} is a close but resolved");
                assert_eq!(c.node_id(), id);
                opens += 1;
            }
            None => {
                assert!(
                    !bp.is_open(id),
                    "position {id} is an open but did not resolve"
                );
                closes += 1;
            }
        }
    }
    assert!(opens > 0 && closes > 0, "the fixture must contain both");

    assert!(root.at_node_id(bp.len()).is_none(), "one past the end");
    assert!(
        root.at_node_id(bp.len() + 1000).is_none(),
        "far past the end"
    );
    assert!(
        root.at_node_id(usize::MAX).is_none(),
        "no overflow, just None"
    );
}

/// #2072 step 1: the token is constant across a document and differs
/// between two documents that are alive at the same time -- including
/// two indices built from *identical* bytes, which is exactly the shape
/// the reindex bridge produces and the shape a value-based check could
/// not tell apart.
#[test]
fn document_token_is_per_index_not_per_node_2072() {
    let json: &[u8] = br#"{"a":[1,2],"b":"c"}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let token = root.document_token();
    for c in document_order_cursors(root) {
        assert_eq!(
            c.document_token(),
            token,
            "bp {} disagreed about its own document",
            c.node_id() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
        );
    }

    let same_bytes: &[u8] = br#"{"a":[1,2],"b":"c"}"#;
    let other = JsonIndex::build(same_bytes);
    assert_ne!(
        token,
        other.root(same_bytes).document_token(),
        "two live indices over equal bytes are still two documents"
    );
}

/// #3180: a list opened on an *empty* container names that container
/// through `whole_container_cursor` -- the tagged slot -- while every
/// navigation reader still sees an empty list. A list that is merely
/// *exhausted* or partly consumed names nothing: it is a suffix, not the
/// container.
#[cfg(target_pointer_width = "64")]
#[test]
fn whole_container_cursor_names_an_empty_container_3180() {
    fn fields(v: StandardJson<'_>) -> JsonFields<'_> {
        match v {
            StandardJson::Object(f) => f,
            _ => panic!("not an object"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every caller passes an object (#3180)"
        }
    }
    fn elements(v: StandardJson<'_>) -> JsonElements<'_> {
        match v {
            StandardJson::Array(e) => e,
            _ => panic!("not an array"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every caller passes an array (#3180)"
        }
    }

    // Empty roots.
    let json: &[u8] = b"{}";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let f = fields(root.value());
    assert_eq!(
        f.whole_container_cursor().map(|c| c.bp_position()),
        Some(root.bp_position())
    );
    assert!(f.is_empty());
    assert!(f.uncons().is_none());
    assert!(!f.ends_unpaired());
    assert!(f.unpaired_tail().is_none());
    assert!(matches!(f.find("a"), Ok(None)));
    assert_eq!(f.find_cursor("a").map(|c| c.is_some()), Ok(false));
    assert_eq!(f.count(), 0);
    assert_eq!(f.document_text(), Some(json));

    let json: &[u8] = b"[]";
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let e = elements(root.value());
    assert_eq!(
        e.whole_container_cursor().map(|c| c.bp_position()),
        Some(root.bp_position())
    );
    assert!(e.is_empty());
    assert!(e.uncons().is_none());
    assert!(e.uncons_cursor().is_none());
    assert!(e.get(0).is_none());
    assert!(e.get_fast(0).is_none());
    assert_eq!(e.count(), 0);
    assert_eq!(e.document_text(), Some(json));

    // Nested empty containers: the node named is the child's, not the root's.
    let json: &[u8] = br#"{"a":{},"b":[]}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let top = fields(root.value());
    let a = top.find_cursor("a").unwrap().unwrap();
    let b = top.find_cursor("b").unwrap().unwrap();
    assert_ne!(a.bp_position(), root.bp_position());
    let fa = fields(a.value());
    assert_eq!(
        fa.whole_container_cursor().map(|c| c.bp_position()),
        Some(a.bp_position())
    );
    assert!(fa.is_empty());
    let eb = elements(b.value());
    assert_eq!(
        eb.whole_container_cursor().map(|c| c.bp_position()),
        Some(b.bp_position())
    );
    assert!(eb.is_empty());
    // The non-empty root still answers through the first-child hop.
    assert_eq!(
        top.whole_container_cursor().map(|c| c.bp_position()),
        Some(root.bp_position())
    );

    // Exhausted and partly consumed lists are suffixes: no node.
    let json: &[u8] = br#"{"a":1}"#;
    let index = JsonIndex::build(json);
    let (_, rest) = fields(index.root(json).value()).uncons().unwrap();
    assert!(rest.is_empty());
    assert!(rest.whole_container_cursor().is_none());
    assert!(rest.document_text().is_none());
    let json: &[u8] = b"[1,2]";
    let index = JsonIndex::build(json);
    let (_, rest) = elements(index.root(json).value()).uncons().unwrap();
    assert!(!rest.is_empty());
    assert!(rest.whole_container_cursor().is_none());
    let (_, rest) = rest.uncons().unwrap();
    assert!(rest.is_empty());
    assert!(rest.whole_container_cursor().is_none());
}

/// #3180: the empty-container tag never shows in `{:?}` output -- the
/// derived impl would have printed the tagged `bp_pos` as a huge number.
#[cfg(target_pointer_width = "64")]
#[test]
fn empty_container_debug_hides_the_tag_3180() {
    let tag = EMPTY_CONTAINER_TAG.to_string();
    for json in [&b"{}"[..], b"[]", b"{\"a\":1}", b"[1]"] {
        let index = JsonIndex::build(json);
        let shown = format!("{:?}", index.root(json).value());
        assert!(!shown.contains(&tag), "{shown}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- panic-message format argument (#3180)"
        let empty = json.len() == 2;
        assert_eq!(shown.contains("empty_container"), empty, "{shown}");
    }
}

/// #3180: the tag lives in `bp_pos`'s top bit precisely so the list
/// types do not grow -- they are `Copy` and on the hottest JSON
/// iteration path.
#[cfg(target_pointer_width = "64")]
#[test]
fn list_types_stay_one_cursor_wide_3180() {
    use core::mem::size_of;
    assert_eq!(size_of::<JsonCursor<'_>>(), 32);
    assert_eq!(size_of::<Option<JsonCursor<'_>>>(), 32);
    assert_eq!(size_of::<JsonFields<'_>>(), 32);
    assert_eq!(size_of::<JsonElements<'_>>(), 32);
    assert_eq!(size_of::<StandardJson<'_>>(), 40);
}

/// `key_raw_unescaped_with_end` (#3343) answers the span and where it
/// ends from one scan, and only where the two-call path would agree:
/// an unterminated span has no closing quote to end at (`find_end` stops at
/// the text's end, #5541, so the two paths would agree by accident) and an
/// escaped one is not its own decoded key, so both decline.
#[test]
fn key_raw_unescaped_with_end_declines_what_the_two_calls_would_split_3343() {
    use crate::jq::document::DocumentValue;
    fn key(text: &[u8]) -> StandardJson<'_> {
        StandardJson::String(JsonString { text, start: 1 })
    }

    let closed = key(br#"{"abc":1}"#);
    assert_eq!(
        closed.key_raw_unescaped_with_end(),
        Some((&b"abc"[..], 6)),
        "ends one past the closing quote"
    );
    assert_eq!(closed.text_end(), Some(6));

    let open = key(br#"{"abc"#);
    assert!(
        open.key_raw_unescaped().is_some(),
        "the old raw-span probe still hashes an unterminated span"
    );
    assert_eq!(open.key_raw_unescaped_with_end(), None);

    assert_eq!(key(br#"{"a\nb":1}"#).key_raw_unescaped_with_end(), None);
    assert_eq!(
        key(br#"{"":1}"#).key_raw_unescaped_with_end(),
        Some((&b""[..], 3))
    );
}

/// #5541: a string that never closes ends at the end of the text, not one
/// byte past it -- `raw_bytes` sliced `text[start..len + 1]` and panicked.
/// Both ways of leaving the string unclosed are covered: running out of
/// bytes, and a trailing backslash whose escaped byte is the one missing.
#[test]
fn unterminated_string_span_stops_at_end_of_text_5541() {
    for text in [
        &br#"["abc"#[..],
        &br#"["abc\"#[..],
        &br#"["abc\\"#[..],
        &b"["[..],
    ] {
        let s = JsonString { text, start: 1 };
        assert_eq!(s.end(), text.len(), "{:?}", core::str::from_utf8(text));
        assert_eq!(s.raw_bytes(), &text[1..]);
    }
    let closed = JsonString {
        text: br#"["abc"]"#,
        start: 1,
    };
    assert_eq!(closed.end(), 6);
    assert_eq!(closed.raw_bytes(), br#""abc""#);
}

/// #7260: the JSON lookups' own malformed-key test answers what the shared one does, for keys
/// that decode, keys that do not (#1247), and keys the grammar never allowed (#1995).
#[test]
fn json_key_is_malformed_agrees_with_the_shared_predicate_7260() {
    use crate::jq::document::key_is_malformed;
    for text in [
        &br#"{"a":1}"#[..],
        br#"{"":1}"#,
        br#"{"a\u0062":1}"#,
        br#"{"\ud800":1}"#,
        br#"{"a\q":1}"#,
        b"{\"a\xff\":1}",
        br#"{"a":1,123:2}"#,
        br#"{"a":1,true:2}"#,
        br#"{"a":1,null:2}"#,
        br#"{"a":1,[1]:2}"#,
        br#"{"a":1,{}:2}"#,
    ] {
        let index = JsonIndex::build(text);
        let root = index.root(text);
        let StandardJson::Object(mut fields) = root.value() else {
            panic!("an object: {:?}", String::from_utf8_lossy(text));
        };
        while let Some((field, rest)) = fields.uncons() {
            let key = field.key();
            assert_eq!(
                json_key_is_malformed(&key),
                key_is_malformed(&key),
                "{:?}",
                String::from_utf8_lossy(text)
            );
            fields = rest;
        }
    }
}

/// #7260: `decodes_to` answers what decoding the key and comparing it answers, for every
/// pairing of these key texts (escapes, invalid UTF-8 and escapes, unclosed strings, a
/// multi-byte character split where the two differ) with these names.
#[test]
fn decodes_to_agrees_with_decoding_the_key_7260() {
    let keys: [&[u8]; 22] = [
        br#""""#,
        br#""a""#,
        br#""ab""#,
        br#""abc""#,
        br#""a\u0062""#,
        br#""\u0061b""#,
        br#""a\"b""#,
        br#""a\\b""#,
        br#""a\qb""#,
        br#""\ud800""#,
        "\"\u{e9}\"".as_bytes(),
        "\"\u{e8}\"".as_bytes(),
        br#""\u00e9""#,
        b"\"a\xffb\"",
        b"\"ab\xff\"",
        b"\"\xc3\"",
        br#""ab"#,
        br#""a"#,
        br#"""#,
        br#""a\"#,
        br#""ab\n""#,
        br#""name": 1"#,
    ];
    let names = [
        "", "a", "ab", "abc", "a\"b", "a\\b", "\u{e9}", "\u{e8}", "ab\n", "name", "b",
    ];
    for key in keys {
        let mut text = alloc::vec![b'{'];
        text.extend_from_slice(key);
        let s = JsonString {
            text: &text,
            start: 1,
        };
        for name in names {
            assert_eq!(
                s.decodes_to(name),
                s.as_str().is_ok_and(|k| k == name),
                "key {:?}, name {name:?}",
                String::from_utf8_lossy(key)
            );
        }
    }
}

/// #4217: `build_reindex_scalar_from` overwrites the buffers it is given.
/// Parts full of stale bits, longer and shorter than the index being
/// built, must give the index `build_reindex_scalar` makes -- interest
/// bits, rank at every position, parentheses -- and `take_scalar_parts`
/// must return the same buffers (not copies) for the next build.
#[test]
fn scalar_index_built_from_dirty_parts_matches_a_fresh_one_4217() {
    for len in [1usize, 2, 63, 64, 65, 128, 129, 1000] {
        for stale_words in [0usize, 1, 3, 40] {
            let dirty = ScalarIndexParts {
                ib: alloc::vec![u64::MAX; stale_words],
                ib_rank: alloc::vec![u32::MAX; stale_words + 5],
                bp_words: alloc::vec![u64::MAX; stale_words],
            };
            let reused = JsonIndex::build_reindex_scalar_from(len, dirty);
            let fresh = JsonIndex::build_reindex_scalar(len);
            assert_eq!(
                reused.ib(),
                fresh.ib(),
                "IB, len {len}, stale {stale_words}"
            );
            assert_eq!(reused.ib_len(), fresh.ib_len());
            for p in 0..=len + 64 {
                assert_eq!(reused.ib_rank1(p), fresh.ib_rank1(p), "ib_rank1({p})");
            }
            assert_eq!(reused.bp().words(), fresh.bp().words());
            assert_eq!(reused.bp().len(), fresh.bp().len());
            assert!(format!("{reused:?}").contains("bridge_tokens: true"));
        }
    }

    let mut index = JsonIndex::build_reindex_scalar(200);
    let (ib_ptr, rank_ptr) = (index.ib().as_ptr(), index.ib_rank.as_ptr());
    let parts = index.take_scalar_parts();
    let again = JsonIndex::build_reindex_scalar_from(150, parts);
    assert_eq!(again.ib().as_ptr(), ib_ptr, "the IB buffer is reused");
    assert_eq!(
        again.ib_rank.as_ptr(),
        rank_ptr,
        "the rank buffer is reused"
    );
}
/// #8327: `uncons_cursors` walks the same members as `uncons`, with the key and the value the
/// `DocumentField` holds being the values of the cursors it hands out, on escaped keys,
/// duplicate keys, nested containers and the empty object.
#[test]
fn uncons_cursors_agrees_with_uncons_member_by_member_8327() {
    use crate::jq::document::{DocumentCursor, DocumentFields};
    let docs: [&[u8]; 6] = [
        br#"{"a":1,"b":[1,2],"c":{"d":"x"},"e":null,"f":true}"#,
        br#"{"\u0061b":1,"a\nb":"\u00e9","\"q\"":{"k":[]},"\ud83d\ude00":false}"#,
        br#"{"a":1,"a":2,"a":{"a":3}}"#,
        br"{}",
        br#"{"a":1,}"#,
        br#"{"a" 1,"b":2}"#,
    ];
    for doc in docs {
        let index = JsonIndex::build(doc);
        let root = index.root(doc);
        let StandardJson::Object(fields) = root.value() else {
            panic!("{}", String::from_utf8_lossy(doc)); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every fixture is an object (#8327)"
        };
        let mut by_uncons = fields;
        let mut by_cursors = fields;
        let mut members = 0;
        loop {
            let a = DocumentFields::uncons(&by_uncons);
            let b = DocumentFields::uncons_cursors(&by_cursors);
            let (Some((field, rest_a)), Some((key_cursor, value_cursor, rest_b))) = (a, b) else {
                assert!(
                    DocumentFields::uncons(&by_uncons).is_none()
                        && DocumentFields::uncons_cursors(&by_cursors).is_none(),
                    "one walk ended before the other: {}",
                    String::from_utf8_lossy(doc) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design: a panic-message argument (#8327)"
                );
                break;
            };
            assert!(field.key_cursor.same_node(&key_cursor));
            assert!(field.value_cursor.same_node(&value_cursor));
            assert_eq!(
                format!("{:?}", field.key),
                format!("{:?}", key_cursor.value())
            );
            assert_eq!(
                format!("{:?}", field.value),
                format!("{:?}", value_cursor.value())
            );
            members += 1;
            by_uncons = rest_a;
            by_cursors = rest_b;
        }
        assert_eq!(
            by_uncons.ends_unpaired(),
            by_cursors.ends_unpaired(),
            "{}",
            String::from_utf8_lossy(doc) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design: a panic-message argument (#8327)"
        );
        assert!(members > 0 || doc == br"{}");
    }
}

/// #8583: `plain_transpose_jq` answers the columns on an indexed array of rows, at the root and
/// below it, and declines where the general route raises or the text is not plain. The
/// `json_fast` tests call the read on text alone; this one goes through a real index, so its
/// `subtree_size` check against the read's node count is exercised too.
#[test]
fn plain_transpose_reads_an_indexed_node_8583() {
    use crate::jq::document::DocumentCursor;
    let plain = |text: &str| {
        crate::jq::parse_plain_at(text.as_bytes(), 0)
            .unwrap()
            .0
            .to_json()
    };
    // (document, the node's path, columns): at each step, the first child and then that many
    // next siblings.
    let answers: [(&[u8], &[usize], &str); 5] = [
        (b"[[1,2],null,[3]]", &[], "[[1,null,3],[2,null,null]]"),
        (b"[[1],[2,3,4]]", &[], "[[1,2],[null,3],[null,4]]"),
        (b"[[],null]", &[], "[]"),
        // `.a` of an object: its first child is the key, the next one the value.
        (br#"{"a":[[1],[2,3]],"b":0}"#, &[1], "[[1,2],[null,3]]"),
        (b"[5,[[1,2]]]", &[1], "[[1],[2]]"),
    ];
    fn node<'a>(root: JsonCursor<'a>, path: &[usize]) -> JsonCursor<'a> {
        let mut at = root;
        for &step in path {
            at = at.first_child().unwrap();
            for _ in 0..step {
                at = at.next_sibling().unwrap();
            }
        }
        at
    }
    for (doc, path, want) in answers {
        let index = JsonIndex::build(doc);
        let at = node(index.root(doc), path);
        let text = String::from_utf8_lossy(doc);
        let columns = at
            .plain_transpose_jq()
            .unwrap_or_else(|| panic!("declined {text}")); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design: a panic-message argument (#8583)"
        assert_eq!(columns.to_json(), plain(want), "{text}");
    }
    // `[]` is childless, so not a container to the index: the general route answers `[]`.
    for doc in [
        &b"[]"[..],
        b"[[1],\"x\"]",
        b"[[1],{\"a\":1}]",
        b"[[1,,2]]",
        b"[[1 2]]",
        br#"{"a":[1]}"#,
        b"[1,2]",
        b"7",
    ] {
        let index = JsonIndex::build(doc);
        assert!(
            index.root(doc).plain_transpose_jq().is_none(),
            "{}",
            String::from_utf8_lossy(doc) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design: a panic-message argument (#8583)"
        );
    }
}

#[test]
fn test_try_write_canonical_identity_pre_index() {
    // Canonical compact: written directly without needing JsonIndex.
    let compact = br#"  {"a":1,"b":[true,null,"hi"]}  "#;
    let mut out = String::new();
    let res =
        try_write_canonical_identity_pre_index(compact, IndentSpec::COMPACT, &mut out).unwrap();
    assert!(res.is_none());
    assert_eq!(out, r#"{"a":1,"b":[true,null,"hi"]}"#);

    // Canonical indented: re-indented directly without needing JsonIndex.
    let mut pretty = String::new();
    let res = try_write_canonical_identity_pre_index(compact, IndentSpec::spaces(2), &mut pretty)
        .unwrap();
    assert!(res.is_none());
    assert_eq!(
        pretty,
        "{\n  \"a\": 1,\n  \"b\": [\n    true,\n    null,\n    \"hi\"\n  ]\n}"
    );

    // Repeated keys: returns pre-scan for reuse via `stream_json_with_pre_scan`.
    let dup = br#"{"a":1,"b":2,"a":3}"#;
    let mut out = String::new();
    let pre = try_write_canonical_identity_pre_index(dup, IndentSpec::COMPACT, &mut out)
        .unwrap()
        .expect("duplicate key falls back to indexed render");
    assert_eq!(out, "");
    let idx = JsonIndex::build(dup);
    idx.root(dup)
        .stream_json_with_pre_scan(
            &mut out,
            IndentSpec::COMPACT,
            false,
            JsonConvention::JqCompat,
            pre,
        )
        .unwrap();
    assert_eq!(out, r#"{"a":3,"b":2}"#);

    // Nested repeated keys: also carried without rescan.
    let nested_dup = br#"[{"x":1},{"a":1,"a":2}]"#;
    let mut out = String::new();
    let pre = try_write_canonical_identity_pre_index(nested_dup, IndentSpec::COMPACT, &mut out)
        .unwrap()
        .expect("nested duplicate key falls back");
    assert_eq!(out, "");
    let idx = JsonIndex::build(nested_dup);
    idx.root(nested_dup)
        .stream_json_with_pre_scan(
            &mut out,
            IndentSpec::COMPACT,
            false,
            JsonConvention::JqCompat,
            pre,
        )
        .unwrap();
    assert_eq!(out, r#"[{"x":1},{"a":2}]"#);

    // Non-canonical whitespace, trailing garbage, empty, invalid UTF-8, and
    // depth > 128 all decline cleanly so the indexed path handles them.
    let deep = format!("{}1{}", "[".repeat(130), "]".repeat(130));
    for doc in [
        &b""[..],
        b"   \n\t ",
        b"{\"a\": 1}",
        b"{\"a\":1} trailing",
        b"\"bad\xffutf8\"",
        deep.as_bytes(),
    ] {
        let mut out = String::new();
        let pre =
            try_write_canonical_identity_pre_index(doc, IndentSpec::COMPACT, &mut out).unwrap();
        assert!(
            pre.is_some(),
            "expected decline for {:?}",
            String::from_utf8_lossy(doc)
        );
        assert_eq!(out, "");
    }
}
