use super::*;
use crate::jq::eval::parse_complete_json_indexed;

/// The two routes agree: the reader either declines, or builds what the indexed route builds.
fn agrees(text: &str) -> bool {
    match parse_plain(text) {
        None => true,
        Some(fast) => match parse_complete_json_indexed(text.as_bytes()) {
            Ok(slow) => fast.to_json() == slow.to_json() && fast == slow,
            Err(_) => false,
        },
    }
}

/// The lazy scan checks a document against serde's reader of nothing ([`IgnoredAny`]), and so
/// does this.
///
/// [`IgnoredAny`]: serde::de::IgnoredAny
///
/// For a container, the values the lazy scan asks about: [`plain_value_end`] either declines,
/// or ends it where serde's stream reader ends it, and it accepts every one the reader builds
/// (#7260; surrogate pairs included since #7758). (A scalar's end is where serde would look at the
/// byte after it, which the caller decides.)
#[cfg(feature = "serde")]
fn end_agrees(text: &str) -> bool {
    let bytes = text.as_bytes();
    let start = bytes
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .count();
    if !matches!(bytes.get(start), Some(b'{' | b'[')) {
        return true;
    }
    let end = plain_value_end(text, start);
    let mut stream =
        serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde::de::IgnoredAny>();
    let serde_end = matches!(stream.next(), Some(Ok(_))).then(|| start + stream.byte_offset());
    if end.is_some() && end != serde_end {
        return false;
    }
    if parse_plain(text).is_some() {
        return end == Some(text.trim_end_matches([' ', '\t', '\n', '\r']).len());
    }
    true
}

/// The keys of a record, for the sharing tests below.
fn keys_of(value: &OwnedValue) -> Vec<&SharableString> {
    let map = value.as_object().expect("an object");
    (0..map.len())
        .map(|i| map.key_at(i).expect("a key"))
        .collect()
}

/// #7260: a record repeating the previous record's key at the same position shares that key's
/// storage (one string for the key of every record), and so does a nested record's key; a
/// key the previous record has elsewhere, or one whose text holds an escape, is its own. The
/// values are what the indexed route builds either way.
#[test]
fn records_share_the_keys_they_repeat_7260() {
    let text = r#"[{"id":1,"name":"a","at":{"x":1}},{"id":2,"name":"b","at":{"x":2}},
            {"name":"c","id":3},{"id":4,"n\u0061me":"d"},{"id":5,"name":"e"}]"#;
    assert!(agrees(text));
    let value = parse_plain(text).expect("plain");
    let items = value.as_array().expect("an array");
    let (first, second) = (keys_of(&items[0]), keys_of(&items[1]));
    assert!(first[0].ptr_eq(second[0]) && first[1].ptr_eq(second[1]));
    let nested = |i: usize| keys_of(&items[i].as_object().unwrap()["at"])[0].clone();
    assert!(nested(0).ptr_eq(&nested(1)), "a nested record's key");
    // Reordered: neither key is at the position it had.
    let third = keys_of(&items[2]);
    assert!(!third[0].is_shared() && !third[1].is_shared());
    // An escaped key reads through the plain path; the next record's plain `"name"` is its
    // decoded text, so that one shares it.
    let (fourth, fifth) = (keys_of(&items[3]), keys_of(&items[4]));
    assert_eq!(fourth[1].as_str(), "name");
    assert!(fifth[0].ptr_eq(fourth[0]) && fifth[1].ptr_eq(fourth[1]));
    assert!(
        !fourth[1].ptr_eq(second[1]),
        "the escaped key was read, not shared"
    );
    // A stream of records shares across its documents.
    let stream = parse_plain_stream("{\"k\":1}\n{\"k\":2}\n").expect("plain");
    assert!(keys_of(&stream[0])[0].ptr_eq(keys_of(&stream[1])[0]));
    assert_eq!(stream[1].to_json(), r#"{"k":2}"#);
}

#[cfg(feature = "serde")]
#[test]
fn plain_value_end_is_where_serde_ends_the_value_7260() {
    for text in [
        "{}",
        "[]",
        "{\"a\":1,\"b\":[true,null,{\"c\":\"d\"}]} x",
        "[1, 2.5e-3, -0, \"\\n\\u0041\"]]",
        "{\"a\":1,\"a\":2}",
        "[1,]",
        "[01]",
        "[1.]",
        "[\"\\ud83d\\ude00\"]",
        "[\"a\nb\"]",
        "[nan]",
        "{\"a\" 1}",
    ] {
        assert!(end_agrees(text), "ends differ on {text:?}");
    }
    assert_eq!(plain_value_end("[1] [2]", 0), Some(3));
    assert_eq!(plain_value_end("[1] [2]", 4), Some(7));
    assert_eq!(plain_value_end(r#"{"a":{"b":[]}}"#, 0), Some(14));
    // Deeper than the limit and a lone surrogate half of either kind are the caller's; a high
    // half followed by a low one is read, as the reader reads it (#7758), and so is a repeated
    // key the reader declines.
    let deep = |n: usize| alloc::format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(plain_value_end(&deep(PLAIN_END_MAX_DEPTH), 0).is_some());
    assert!(plain_value_end(&deep(PLAIN_END_MAX_DEPTH + 1), 0).is_none());
    assert_eq!(plain_value_end(r#"["\ud83d\ude00"]"#, 0), Some(16));
    assert_eq!(plain_value_end(r#"["\uD83D\uDE00", "x"]"#, 0), Some(21));
    for lone in [
        r#"["\ud83d"]"#,
        r#"["\udc00"]"#,
        r#"["\ud83dx"]"#,
        r#"["\ud83d\u0041"]"#,
        r#"["\ud83d\ud83d\ude00"]"#,
        r#"["\udc00\ud83d"]"#,
        r#"{"\ud800":1}"#,
        r#"["\ud83d\ude0"]"#,
        r#"["\ud83d\"]"#,
    ] {
        assert!(plain_value_end(lone, 0).is_none(), "{lone}");
    }
    assert!(plain_value_end(r#"{"a":1,"a":2}"#, 0).is_some());
}

#[test]
fn plain_documents_are_read_as_the_indexed_route_reads_them() {
    for text in [
        "null",
        "true",
        "false",
        "0",
        "-0",
        "1.5",
        "-1.50",
        "1e5",
        "1E-5",
        "100000000000000000000",
        "1.7976931348623157e308",
        "1e1000",
        "9007199254740993",
        "3.14159265358979323846",
        "\"\"",
        "\"abc\"",
        "\"a\\nb\\t\\\"\\\\\\/\"",
        "\"\\u00e9\\u0041\\u0000\"",
        "\"\\ud83d\\ude00 x \\ud83d\\ude00\"",
        "\"caf\u{e9} \u{1f600}\"",
        "[]",
        "[ ]",
        "{}",
        "{ }",
        "[1,2,3]",
        " [ 1 , 2 ] ",
        "{\"a\":1,\"b\":[true,null,{\"c\":\"d\"}]}",
        "{\"id\":7,\"name\":\"User7\",\"email\":\"user7@example.com\",\"age\":25,\"active\":true,\"score\":70.5}",
        "[[[[1]]]]",
        "\t\n\r 1 \t\n\r",
    ] {
        assert!(parse_plain(text).is_some(), "declined {text:?}");
        assert!(agrees(text), "differs on {text:?}");
    }
}

#[test]
fn what_is_not_plain_is_declined() {
    for text in [
        "",
        " ",
        "nan",
        "NaN",
        "Infinity",
        "-Infinity",
        "nullx",
        "true1",
        "tru",
        "007",
        "+1",
        ".5",
        "1.",
        "1e",
        "0x10",
        "1 2",
        "[1,]",
        "[,1]",
        "[1 2]",
        "{\"a\":1,}",
        "{\"a\" 1}",
        concat!("{", "a:1}"),
        "{\"a\":1,\"a\":2}",
        "\"\\ud800\"",
        "\"\\ud83d\"",
        "\"\\ud83dx\"",
        "\"\\ud83d\\u0041\"",
        "\"\\ude00\"",
        "\"\\x\"",
        "\"\\u12\"",
        "\"a\nb\"",
        "\"unterminated",
        "'single'",
        "[1]]",
        "\u{feff}1",
        "1\u{c}",
    ] {
        assert!(parse_plain(text).is_none(), "accepted {text:?}");
    }
}

/// The stream form (#6110): every value, or `None` if any one is declined.
#[test]
fn a_stream_of_plain_values_is_read_value_by_value() {
    let one = |text: &str| parse_plain_stream(text).map(|v| v.len());
    assert_eq!(one(""), Some(0));
    assert_eq!(one(" \t\r\n "), Some(0));
    assert_eq!(one("1"), Some(1));
    assert_eq!(one("1 2\n3"), Some(3));
    assert_eq!(one("{\"a\":1}\n{\"a\":2}\n[3]\n"), Some(3));
    assert_eq!(one("\"a\" \"b\" null true []"), Some(5));
    let values = parse_plain_stream("{\"a\":1} [2] \"c\" 4.50").unwrap();
    let each: Vec<OwnedValue> = ["{\"a\":1}", "[2]", "\"c\"", "4.50"]
        .iter()
        .map(|t| parse_plain(t).unwrap())
        .collect();
    assert_eq!(values, each);
    assert_eq!(
        values.iter().map(OwnedValue::to_json).collect::<Vec<_>>(),
        each.iter().map(OwnedValue::to_json).collect::<Vec<_>>()
    );
}

/// A value the text does not set apart, or any one the reader declines, declines the stream:
/// the general route reads the whole text.
#[test]
fn a_stream_with_one_declined_value_is_declined() {
    for text in [
        "[1][2]",
        "1[2]",
        "\"a\"\"b\"",
        "{}{}",
        "1,2",
        "[1] ]",
        "[1] nan",
        "[1] 007",
        "[1] {\"a\":1,\"a\":2}",
        "[1] \"\\ud800\"",
        "[1] [1,]",
        "[1] \"unterminated",
        "\u{feff}[1]",
        "[1]\u{c}",
    ] {
        assert!(parse_plain_stream(text).is_none(), "accepted {text:?}");
    }
    let deep = alloc::format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
    assert!(parse_plain_stream(&alloc::format!("1 {deep}")).is_none());
}

/// The bytes form (#6125): the value at an offset, whatever follows it, and a string checked
/// for UTF-8 as it is cut.
#[test]
fn a_value_at_an_offset_of_bytes_is_read_and_what_follows_is_left_alone() {
    let doc = br#"  {"a":[1,"x\u00e9"],"b":null} trailing {"#;
    let (value, nodes) = parse_plain_at(doc, 2).expect("the object is plain");
    assert_eq!(nodes, 6, "two keys, `[1,\"x\"]`, its two items and `null`");
    assert_eq!(
        value,
        parse_plain(r#"{"a":[1,"x\u00e9"],"b":null}"#).unwrap()
    );
    assert_eq!(value.to_json(), r#"{"a":[1,"xé"],"b":null}"#);
    // An offset inside the text, a container among others.
    assert!(parse_plain_at(br"[[1],[2,3]]", 1).is_some());
    // What is not plain is declined, as `parse_plain` declines it.
    for bad in [
        &br#"{"a":1,"a":2}"#[..],
        br"[1,]",
        br"[007]",
        br#"["\ud800"]"#,
        b"[\"\xff\"]",
        b"[\"caf\xc3\"]",
        br"[nan]",
        br#"{"a":"#,
    ] {
        assert!(parse_plain_at(bad, 0).is_none(), "accepted {bad:?}");
    }
    // Past the end, and on a byte that starts no value.
    assert!(parse_plain_at(b"[1]", 3).is_none());
    assert!(parse_plain_at(b"[1]", 2).is_none());
}

/// #6614: a record tree of 40 nodes nested in a chain is 80 levels (an object and its array
/// per node), and the walk tries this reader on each such subtree: a reader that stops at 64
/// declines it after the whole descent and the walk pays that at every level above.
#[test]
fn a_chain_of_forty_nodes_is_read_in_one_pass_6614() {
    let chain = |n: usize| {
        let mut text = alloc::format!(r#"{{"id":{n},"children":[]}}"#);
        for id in (1..n).rev() {
            text = alloc::format!(r#"{{"id":{id},"children":[{text}]}}"#);
        }
        text
    };
    for n in [30, 40, 50, 63] {
        let text = chain(n);
        let (value, nodes) = parse_plain_at(text.as_bytes(), 0)
            .unwrap_or_else(|| panic!("{n} nodes ({} levels) must be read", 2 * n));
        // Per node: two keys, the `id` value, the `children` array and the child object that
        // sits in it; the root itself is not counted.
        assert_eq!(nodes, 5 * n - 1, "{n} nodes");
        assert_eq!(value.to_json(), text, "{n} nodes");
    }
    // 64 nodes is exactly the limit; 65 is one level past it.
    assert!(parse_plain_at(chain(64).as_bytes(), 0).is_some());
    assert!(parse_plain_at(chain(65).as_bytes(), 0).is_none());
}

/// #6614: the reader recurses once per level, and the limit is now 128. A debug build has the
/// largest frames, so a 256 KiB thread (an eighth of the 2 MiB a library caller's spawned thread
/// gets) reading the deepest nesting it accepts, as arrays and as objects, shows the room that
/// is left.
#[cfg(feature = "std")]
#[test]
fn the_deepest_nesting_is_read_on_a_small_stack_6614() {
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            // MAX_DEPTH containers, the innermost empty: a scalar inside the last one would
            // be a value at depth MAX_DEPTH, which the reader declines.
            let arrays = alloc::format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
            let objects = alloc::format!(
                "{}{{}}{}",
                r#"{"a":"#.repeat(MAX_DEPTH - 1),
                "}".repeat(MAX_DEPTH - 1)
            );
            for text in [arrays, objects] {
                let value = parse_plain(&text).expect("the deepest nesting is read");
                assert_eq!(value.to_json(), text);
            }
        })
        .expect("spawns");
    handle.join().expect("no stack overflow");
}

#[test]
fn nesting_past_the_limit_is_declined() {
    let deep = |n: usize| alloc::format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(parse_plain(&deep(MAX_DEPTH)).is_some());
    assert!(parse_plain(&deep(MAX_DEPTH + 1)).is_none());
    assert!(parse_plain(&deep(100_000)).is_none());
}

/// A deterministic sweep of generated texts, valid and mangled: wherever the reader answers,
/// the indexed route answers the same.
#[test]
fn generated_documents_agree_with_the_indexed_route() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    fn gen(next: &mut impl FnMut() -> u64, depth: usize, out: &mut String) {
        let pick = next() % if depth > 4 { 7 } else { 10 };
        match pick {
            0 => out.push_str("null"),
            1 => out.push_str(if next().is_multiple_of(2) {
                "true"
            } else {
                "false"
            }),
            2 => {
                let n = [
                    "0",
                    "-0",
                    "7",
                    "-12",
                    "3.5",
                    "-0.25",
                    "1e3",
                    "2E-2",
                    "123456789012345678",
                    "1.0",
                    "10.50",
                    "9223372036854775807",
                    "9223372036854775808",
                    "1e999",
                    "007",
                    "+1",
                    ".5",
                    "1.",
                    "0x1",
                    "-",
                    "1e",
                ];
                out.push_str(n[(next() % n.len() as u64) as usize]);
            }
            3..=5 => {
                let words = [
                    "",
                    "a",
                    "User7",
                    "caf\u{e9}",
                    "\u{1f600}",
                    "a\\nb",
                    "q\\\"q",
                    "\\u0041",
                    "\\u00e9",
                    "\\ud83d\\ude00",
                    "\\ud800",
                    "\\/",
                    "tab\\t",
                    "bad\\x",
                    "a b",
                ];
                out.push('"');
                out.push_str(words[(next() % words.len() as u64) as usize]);
                out.push('"');
            }
            6 => {
                out.push_str(["nan", "NaN", "Infinity", "-Infinity", "nul"][(next() % 5) as usize]);
            }
            7 | 8 => {
                out.push('[');
                for i in 0..next() % 4 {
                    if i > 0 {
                        out.push(if next().is_multiple_of(12) { ' ' } else { ',' });
                    }
                    gen(next, depth + 1, out);
                }
                if next().is_multiple_of(15) {
                    out.push(',');
                }
                out.push(']');
            }
            _ => {
                out.push('{');
                for i in 0..next() % 4 {
                    if i > 0 {
                        out.push(',');
                    }
                    let keys = ["a", "b", "id", "name", "a", "k\\u00e9", "x y"];
                    out.push('"');
                    out.push_str(keys[(next() % keys.len() as u64) as usize]);
                    out.push('"');
                    out.push(if next().is_multiple_of(20) { ' ' } else { ':' });
                    gen(next, depth + 1, out);
                }
                out.push('}');
            }
        }
    }
    let mut accepted = 0;
    for _ in 0..20_000 {
        let mut text = String::new();
        if next() % 6 == 0 {
            text.push(' ');
        }
        gen(&mut next, 0, &mut text);
        if next() % 9 == 0 {
            text.push_str([" ", "x", ",", " 1", "\u{c}"][(next() % 5) as usize]);
        }
        if parse_plain(&text).is_some() {
            accepted += 1;
        }
        assert!(agrees(&text), "differs on {text:?}");
        #[cfg(feature = "serde")]
        assert!(end_agrees(&text), "ends differ on {text:?}");
    }
    assert!(
        accepted > 3_000,
        "the sweep must reach the reader: {accepted}"
    );
}

/// #8362: `parse_plain_transpose_at` agrees with `parse_complete_json_indexed` +
/// `transpose_owned` on every input it accepts, and declines malformed JSON, non-array/non-null
/// rows, repeated keys, lone surrogates, deep nesting, and over-cap ragged matrices.
#[test]
fn parse_plain_transpose_agrees_with_general_route_8362() {
    use crate::jq::document::DocumentCursor;
    use crate::jq::eval::transpose_owned;
    use crate::json::JsonIndex;

    let check = |text: &str, expect_some: bool| {
        let bytes = text.as_bytes();
        let index = JsonIndex::build(bytes);
        let root = index.root(bytes);
        let subtree = index.bp().subtree_size(0).unwrap_or(0);
        let got = parse_plain_transpose_at(bytes, 0, subtree);
        assert_eq!(
            got.is_some(),
            expect_some,
            "acceptance mismatch on {text:?}"
        );
        if let Some((fast, nodes)) = got {
            assert_eq!(nodes, subtree, "node count mismatch on {text:?}");
            let owned = parse_complete_json_indexed(bytes).expect("general parse");
            let slow = transpose_owned::<JqSemantics>(&owned).expect("general transpose");
            assert_eq!(fast.to_json(), slow.to_json(), "json differs on {text:?}");
            assert_eq!(fast, slow, "value differs on {text:?}");
            assert_eq!(
                root.plain_transpose_jq().as_ref(),
                if root.is_container() {
                    Some(&fast)
                } else {
                    None
                },
                "cursor plain_transpose_jq mismatch on {text:?}"
            );
        }
    };

    // Accepted plain matrices: empty, uniform, ragged (both directions), null rows, objects.
    for text in [
        "[]",
        "[[]]",
        "[[],[]]",
        "[null]",
        "[[1,2],[3,4]]",
        "[[1,2],[3]]",
        "[[1],[2,3],[]]",
        "[[1,2,3],[4],[5,6]]",
        "[null,[1,2]]",
        "[[1,2],null]",
        "[[1,2],[3,4],[5,6],[7,8],[9,10]]",
        r#"[[{"id":1,"name":"a"},{"x":1}],[{"id":2,"name":"b"},{"x":2}]]"#,
        r#"[[1,2.5,-0.0,1e10],[true,false,"hi\n\u0041\ud83d\ude00",{"k":[]}]]"#,
    ] {
        check(text, true);
    }

    // Uniform prefix followed by a huge object (exercises presize + shrink_to_fit).
    let big_obj: String = (0..64)
        .map(|i| alloc::format!("\"k{i}\":{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let skewed = alloc::format!("[[1],[2],[3],[4],[{{{big_obj}}}]]");
    check(&skewed, true);

    // Declined: non-arrays, non-array/non-null rows, malformed JSON, surrogates, dup keys,
    // deep nesting, and over-cap ragged inputs.
    let deep = alloc::format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
    let zeros = alloc::vec!["0"; 2000].join(",");
    let empties = alloc::vec!["[]"; 2000].join(",");
    let ragged_long_first = alloc::format!("[[{zeros}],{empties}]");
    let ragged_empty_first = alloc::format!("[{empties},[{zeros}]]");
    // Crosses TRANSPOSE_FREE_CELLS (1024 * 1024 = 1_048_576) on an exact full-width final row
    // (1024 * 1025 = 1_049_600 > 1_048_576 while 16 * (2048 + 1025) = 49_168).
    let zeros_1024 = alloc::vec!["0"; 1024].join(",");
    let empties_1023 = alloc::vec!["[]"; 1023].join(",");
    let ragged_full_width_cross = alloc::format!("[[{zeros_1024}],{empties_1023},[{zeros_1024}]]");
    for text in [
        "null",
        "5",
        "{}",
        r#"{"a":[1,2],"b":[3]}"#,
        "[0]",
        "[1]",
        "[[1],true]",
        r#"[[1],"ab"]"#,
        r#"[{"a":1},[2]]"#,
        "[[1 2]]",
        "[[1,,2]]",
        "[[1,2,]]",
        "[[1,2],]",
        "[[1,2] [3,4]]",
        "[[007]]",
        r#"[["\ud800"]]"#,
        r#"[[{"a":1,"a":2}]]"#,
        &deep,
        &ragged_long_first,
        &ragged_empty_first,
        &ragged_full_width_cross,
    ] {
        check(text, false);
    }
}

/// #8568: arrays read by `json_fast` are built at their exact block capacity (24 + 32n bytes
/// inline) across 0, 1, 2, 3, 5, and 300 elements, both standalone and nested, without keeping
/// power-of-two `Vec` growth slack.
#[test]
fn arrays_have_exact_block_capacity_8568() {
    let elem_size = core::mem::size_of::<OwnedValue>();
    let elem_align = core::mem::align_of::<OwnedValue>();
    let header_size = (3 * core::mem::size_of::<usize>() + elem_align - 1) & !(elem_align - 1);
    let make_int_array = |n: usize| {
        let body: String = (0..n)
            .map(|i| alloc::format!("{i}"))
            .collect::<Vec<_>>()
            .join(",");
        alloc::format!("[{body}]")
    };
    let assert_exact = |value: &OwnedValue, expected_len: usize, label: &str| {
        assert!(
            matches!(value, OwnedValue::Array(_)),
            "{label}: expected an array"
        );
        if let OwnedValue::Array(arr) = value {
            assert_eq!(arr.len(), expected_len, "{label}: len");
            assert_eq!(arr.storage_capacity(), expected_len, "{label}: capacity");
            assert_eq!(
                arr.storage_inline_bytes(),
                Some(header_size + expected_len * elem_size),
                "{label}: inline bytes"
            );
        }
    };
    let assert_external = |value: &OwnedValue, expected_len: usize, label: &str| {
        assert!(
            matches!(value, OwnedValue::Array(_)),
            "{label}: expected an array"
        );
        if let OwnedValue::Array(arr) = value {
            assert_eq!(arr.len(), expected_len, "{label}: len");
            assert_eq!(
                arr.storage_inline_bytes(),
                None,
                "{label}: stays external without copying"
            );
        }
    };

    // Standalone arrays via `parse_plain`, `parse_plain_at`, and `parse_plain_stream`.
    for n in [0, 1, 2, 3, 5, 300] {
        let text = make_int_array(n);
        let label = alloc::format!("standalone len={n}");
        let v = parse_plain(&text).expect("plain");
        assert_exact(&v, n, &label);
        assert!(agrees(&text), "{label}: agrees");

        let (v_at, _) = parse_plain_at(text.as_bytes(), 0).expect("plain_at");
        assert_exact(&v_at, n, &alloc::format!("parse_plain_at len={n}"));

        let stream = parse_plain_stream(&text).expect("plain_stream");
        assert_eq!(stream.len(), 1);
        assert_exact(&stream[0], n, &alloc::format!("parse_plain_stream len={n}"));
    }

    // Nested arrays of every tested length inside an outer array: every inner row and the
    // outer array itself are exact-sized inline blocks.
    let nested_lens = [0, 1, 2, 3, 5, 300, 2, 1, 0, 5];
    let nested_text = alloc::format!(
        "[{}]",
        nested_lens
            .iter()
            .map(|&n| make_int_array(n))
            .collect::<Vec<_>>()
            .join(",")
    );
    let nested = parse_plain(&nested_text).expect("nested");
    assert_exact(&nested, nested_lens.len(), "outer nested");
    let outer_arr = nested.as_array().unwrap();
    for (i, &n) in nested_lens.iter().enumerate() {
        assert_exact(&outer_arr[i], n, &alloc::format!("nested[{i}] len={n}"));
    }
    assert!(agrees(&nested_text));

    // Nested arrays inside objects inside an outer array (including 2-cell pairs).
    let obj_nested =
        r#"[{"tags":[],"pair":[1,2],"tri":[1,2,3]},{"tags":["a"],"pair":[3,4],"tri":[4,5,6,7,8]}]"#;
    let v = parse_plain(obj_nested).expect("obj_nested");
    assert_exact(&v, 2, "outer obj array");
    let rows = v.as_array().unwrap();
    assert_exact(&rows[0].as_object().unwrap()["tags"], 0, "row0 tags");
    assert_exact(&rows[0].as_object().unwrap()["pair"], 2, "row0 pair");
    assert_exact(&rows[0].as_object().unwrap()["tri"], 3, "row0 tri");
    assert_exact(&rows[1].as_object().unwrap()["tags"], 1, "row1 tags");
    assert_exact(&rows[1].as_object().unwrap()["pair"], 2, "row1 pair");
    assert_exact(&rows[1].as_object().unwrap()["tri"], 5, "row1 tri");

    // Large outermost array (>= ARRAY_EXTERNAL_MIN_BYTES) hands `scratch` over directly as an
    // external block without copying.
    let big_n = ARRAY_EXTERNAL_MIN_BYTES / elem_size + 100;
    let big_text = make_int_array(big_n);
    let big = parse_plain(&big_text).expect("big outer");
    assert_external(&big, big_n, "large outermost array");

    // In a stream (`in_array: false`), small arrays (< 16 KiB) stay exact inline while large
    // top-level arrays (>= 16 KiB) hand `scratch` over zero-copy as external blocks without
    // leaving a huge scratch buffer idle for subsequent documents.
    let mixed_stream_text = alloc::format!("[1,2,3]\n{big_text}\n[4,5,6,7,8]\n");
    let mixed_stream = parse_plain_stream(&mixed_stream_text).expect("mixed stream");
    assert_eq!(mixed_stream.len(), 3);
    assert_exact(&mixed_stream[0], 3, "stream small before big");
    assert_external(&mixed_stream[1], big_n, "stream large top-level array");
    assert_exact(&mixed_stream[2], 5, "stream small after big");

    // A large array nested inside an outer array (`in_array: true`) slices out an exact inline
    // block rather than taking the outer array's scratch buffer.
    let nested_big_text = alloc::format!("[{big_text},[1,2,3]]");
    let nested_big = parse_plain(&nested_big_text).expect("nested big");
    assert_exact(&nested_big, 2, "outer around nested big");
    assert_exact(
        &nested_big.as_array().unwrap()[0],
        big_n,
        "nested big stays exact inline",
    );
    assert_exact(
        &nested_big.as_array().unwrap()[1],
        3,
        "sibling after nested big",
    );

    // Large outermost array whose `scratch` was grown past 2x its length by a huge inner array
    // falls back to `array_from_tail` instead of keeping the oversized scratch buffer.
    let outer_n = ARRAY_EXTERNAL_MIN_BYTES / elem_size + 8; // 520 elements (16640 B >= 16384 B)
    let huge_inner_n = outer_n * 4; // grows scratch capacity to >= 2048 > 2 * 520
    let mut parts = Vec::with_capacity(outer_n);
    parts.push(make_int_array(huge_inner_n));
    for i in 1..outer_n {
        parts.push(alloc::format!("{i}"));
    }
    let skewed_text = alloc::format!("[{}]", parts.join(","));
    let skewed = parse_plain(&skewed_text).expect("skewed outer");
    assert_exact(&skewed, outer_n, "skewed outer falls back to exact inline");
    assert_exact(
        &skewed.as_array().unwrap()[0],
        huge_inner_n,
        "huge inner array is exact inline",
    );
}

/// #8568: malformed and truncated arrays at 1, 2, 3+, and nested positions decline cleanly
/// without leaking or leaving partial state.
#[test]
fn truncated_and_malformed_arrays_decline_cleanly_8568() {
    for bad in [
        "[",
        "[1",
        "[1 x]",
        "[1,",
        "[1,2",
        "[1,2 x]",
        "[1,2,",
        "[1,2,3",
        "[1,2,3 x]",
        "[1,2,3,",
        "[1,2,3,4,5,",
        "[[1,2,3,4,5],[6,7,8,9,",
        "[[1,2,3],[4,5,6] x]",
        "[[1,2],[3,4,5],[6,7,nan]]",
    ] {
        assert!(parse_plain(bad).is_none(), "accepted {bad:?}");
        assert!(
            parse_plain_at(bad.as_bytes(), 0).is_none(),
            "accepted {bad:?}"
        );
        assert!(parse_plain_stream(bad).is_none(), "accepted {bad:?}");
    }

    // Sibling key sharing still spans the 1st -> 2nd -> 3rd -> 4th element transitions.
    let text = r#"[{"k":1},{"k":2},{"k":3},{"k":4}]"#;
    let v = parse_plain(text).expect("plain");
    assert!(matches!(v, OwnedValue::Array(_)));
    if let OwnedValue::Array(arr) = &v {
        assert_eq!(arr.storage_capacity(), 4);
        let k0 = keys_of(&arr[0])[0];
        for i in 1..4 {
            assert!(k0.ptr_eq(keys_of(&arr[i])[0]), "element {i} shares key");
        }
    }
}

/// Every object in `value` carries neither shadows nor a source handle, i.e. its `extra` is
/// `None` (I2), which is what [`ObjectMapOf::get_index_mut_unsourced`] needs of a previous
/// record (#8913).
fn all_unsourced(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(map) => {
            map.source().is_none() && !map.has_shadows() && map.values().all(all_unsourced)
        }
        OwnedValue::Array(items) => items.iter().all(all_unsourced),
        _ => true,
    }
}

/// A record of `keys` (indices into a small key set, so a record may repeat one) whose values
/// are numbers or a nested record of the same shape one level down.
fn record_text(keys: &[(u8, bool)], depth: usize) -> String {
    let fields: Vec<String> = keys
        .iter()
        .enumerate()
        .map(|(i, &(k, nest))| {
            let value = if nest && depth < 2 {
                record_text(keys, depth + 1)
            } else {
                i.to_string()
            };
            format!("\"k{k}\":{value}")
        })
        .collect();
    format!("{{{}}}", fields.join(","))
}

proptest::proptest! {
    /// #8913: records the reader builds -- in an array, a stream and a transposed matrix, the
    /// three routes that hand a previous record to [`Reader::object`] -- never carry a source
    /// handle or shadows, so the per-field sibling lookup has nothing to clear; a record that
    /// repeats a key is declined rather than built with shadows. In a debug build the lookup's
    /// own `debug_assert!` checks every previous record too.
    #[test]
    fn reader_records_carry_no_extra_8913(
        shapes in proptest::collection::vec(
            proptest::collection::vec((0u8..6, proptest::bool::ANY), 0..6),
            1..5,
        ),
        rows in 1usize..6,
    ) {
        let records: Vec<String> = (0..rows)
            .map(|r| record_text(&shapes[r % shapes.len()], 0))
            .collect();
        let repeats = |keys: &[(u8, bool)]| {
            let mut seen = [false; 6];
            keys.iter().any(|&(k, _)| core::mem::replace(&mut seen[k as usize], true))
        };
        let any_repeat = (0..rows).any(|r| repeats(&shapes[r % shapes.len()]));
        let array = format!("[{}]", records.join(","));
        proptest::prop_assert!(agrees(&array));
        match parse_plain(&array) {
            Some(value) => proptest::prop_assert!(all_unsourced(&value)),
            None => proptest::prop_assert!(any_repeat, "declined {array}"),
        }
        if let Some(stream) = parse_plain_stream(&records.join("\n")) {
            proptest::prop_assert!(stream.iter().all(all_unsourced));
        }
        let matrix = format!("[{}]", records.iter().map(|r| format!("[{r},{r}]"))
            .collect::<Vec<_>>().join(","));
        let subtree = crate::json::JsonIndex::build(matrix.as_bytes())
            .bp()
            .subtree_size(0)
            .unwrap_or(0);
        if let Some((value, _)) = parse_plain_transpose_at(matrix.as_bytes(), 0, subtree) {
            proptest::prop_assert!(all_unsourced(&value));
        }
    }
}
