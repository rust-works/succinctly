use super::*;

fn warnings(sources: &[&[u8]]) -> Vec<String> {
    let owned: Vec<(Option<usize>, Vec<u8>)> = sources.iter().map(|s| (None, s.to_vec())).collect();
    let mut got = Vec::new();
    // Non-slurp: these templates were all captured against plain
    // `jq --seq -c .`, not `-s`.
    walk_stream(&owned, false, &mut |w| {
        got.push(
            w.strip_prefix("jq: ignoring parse error: ")
                .expect("every warning carries jq's prefix")
                .to_string(),
        );
    });
    got
}

fn assert_warnings(input: &[u8], expected: &[&str]) {
    assert_eq!(warnings(&[input]), expected, "input: {input:?}");
}

/// #5674: the walk takes a run of ordinary string bytes at once. A string long enough to
/// grow the token buffer, one cut by every byte the run stops at, and one ending the stream
/// all give the values and warnings the byte-at-a-time walk gives.
#[test]
fn string_runs_are_walked_as_bytes_5674() {
    let long = "x".repeat(700);
    let stream = format!("\x1e{{\"a\":\"{long}\",\"b\":\"p\\\"q\\\\r\"}}\n\x1e\"{long}\"\n");
    let bytes = stream.as_bytes();
    let first_end = stream.find("}\n").unwrap() + 1;
    assert_eq!(
        walk_values(&[bytes], false),
        vec![(1, first_end), (first_end + 2, bytes.len() - 1)]
    );
    assert_warnings(bytes, &[]);
    // Cut inside a long string by the next RS: the same warning at the same place.
    let cut = format!("\x1e\"{long}\x1e1\n");
    assert_warnings(cut.as_bytes(), &["Truncated value at line 1, column 703"]);
    // A string with a raw newline in it counts the line, and one still open at EOF reports it.
    assert_warnings(
        format!("\x1e\"{long}\n{long}").as_bytes(),
        &["Unfinished string at EOF at line 2, column 700"],
    );
}

/// #7966: a NUL outside a string is `Invalid character` at its own column, the token before it
/// checked first and a value it completes dropped, as jq master (fbee8f4, jqlang/jq#3606) reads
/// it. jq 1.7.1 never saw the bytes from a NUL to the end of an `fgets` read with no newline, and
/// read a NUL glued to a number as the number's end (#7340), as 1.8.2 does; neither is
/// reproduced. Each row was captured from a driver over master's `jv_parse.c` with
/// `JV_PARSE_SEQ`:
///
/// | input                      | jq master                                                         |
/// |----------------------------|-------------------------------------------------------------------|
/// | `\x1e[1\0\n\x1e2\n`        | `Invalid character at line 1, column 4 (need RS to resync)`, `2`  |
/// | `\x1e2.50\0\n\x1e3\n`      | `Invalid character at line 1, column 6 (need RS to resync)`, `3`  |
/// | `\x1etrue\0\n\x1e\0\n`     | `Invalid character` at line 1, column 6 and at line 2, column 2   |
/// | `\x1e"ab" \0\n`            | `"ab"`, `Invalid character at line 1, column 7 (need RS to resync)` |
/// | `\x1e1 \0\x1e2\x1e3\n`     | `1`, `Invalid character` at column 4, `Potentially truncated` at column 7, `3` |
/// | `\x1e"-9\0x\x1e1\n`        | `Potentially truncated top-level numeric value at line 1, column 7`, `1` |
/// | `\x1e"a\0b"\n\x1e1\n`      | the control-character error at line 1, column 6, `1`              |
///
/// Only white space comes between each NUL and the next RS: after a fault, jq master waits for
/// the RS where both releases read on (their `parser_reset` undoes the wait, which master fixed
/// in the same series), and what follows a fault is the reader's best effort (E1, #7967). So
/// master's `Unfinished abandoned text at EOF` after a fault the stream ends in is not asserted
/// here. Before #7966 the first two read `[1]` and `2.50`, the third was `Invalid literal` and
/// `Invalid numeric literal`, and the bytes after a NUL in a read with no newline were never
/// scanned.
#[test]
fn a_nul_outside_a_string_is_invalid_character_7966() {
    let texts = |input: &[u8]| -> Vec<String> {
        let owned = vec![(None, input.to_vec())];
        let walk = walk_stream(&owned, false, &mut |_| {});
        walk.values
            .iter()
            .map(|&(start, end)| String::from_utf8(input[start..end].to_vec()).unwrap())
            .collect()
    };
    assert_warnings(
        b"\x1e[1\x00\n\x1e2\n",
        &["Invalid character at line 1, column 4 (need RS to resync)"],
    );
    assert_eq!(texts(b"\x1e[1\x00\n\x1e2\n"), ["2"]);
    assert_warnings(
        b"\x1e2.50\x00\n\x1e3\n",
        &["Invalid character at line 1, column 6 (need RS to resync)"],
    );
    assert_eq!(texts(b"\x1e2.50\x00\n\x1e3\n"), ["3"]);
    assert_warnings(
        b"\x1etrue\x00\n\x1e\x00\n",
        &[
            "Invalid character at line 1, column 6 (need RS to resync)",
            "Invalid character at line 2, column 2 (need RS to resync)",
        ],
    );
    assert_warnings(
        b"\x1e\"ab\" \x00\n",
        &["Invalid character at line 1, column 7 (need RS to resync)"],
    );
    assert_eq!(texts(b"\x1e\"ab\" \x00\n"), ["\"ab\""]);
    assert_warnings(
        b"\x1e1 \x00\x1e2\x1e3\n",
        &[
            "Invalid character at line 1, column 4 (need RS to resync)",
            "Potentially truncated top-level numeric value at line 1, column 7",
        ],
    );
    assert_eq!(texts(b"\x1e1 \x00\x1e2\x1e3\n"), ["1", "3"]);
    // Unchanged: an RS asks whether an open string's bytes are a number, and those still end
    // at a NUL (`"-9` then NUL is the number `-9`); a NUL in a string is a control character.
    assert_warnings(
        b"\x1e\"-9\x00x\x1e1\n",
        &["Potentially truncated top-level numeric value at line 1, column 7"],
    );
    assert_warnings(
        b"\x1e\"a\x00b\"\n\x1e1\n",
        &["Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 6 (need RS to resync)"],
    );
    // A NUL in a read with no newline is scanned like any other: past a full read, the fault
    // is at its own column (master: `"ab"`, the fault, `4`), and an RS after it is an RS.
    let pad = |head: &[u8], tail: &[u8]| [head, &[b' '; 4200], tail].concat();
    let padded = pad(b"\x1e\"ab\" \x00", b"\n\x1e4\n");
    assert_warnings(
        &padded,
        &["Invalid character at line 1, column 7 (need RS to resync)"],
    );
    assert_eq!(texts(&padded), ["\"ab\"", "4"]);
    assert_eq!(
        texts(&pad(b"\x1e1 \x00\x1e2\x1e3", b"\n\x1e4\n")),
        ["1", "3", "4"]
    );
}

/// #7966: every byte takes part in the BOM, a NUL included: `EF BB` then NUL is a malformed BOM,
/// whether or not the read it is in ends in a newline. Before #7966 a NUL that ended a read with
/// no newline was no byte to the match (#7340), so the BOM could still complete after it.
/// `consumed` is where the scanner starts.
#[test]
fn bom_prefix_reads_every_byte_7966() {
    let one = |raw: &[u8]| bom_prefix(&[(None, raw.to_vec())]);
    let bom = |consumed, malformed| BomPrefix {
        consumed,
        malformed,
    };
    assert_eq!(one(b"\xef\xbb\x00x"), bom(2, true));
    assert_eq!(one(b"\xef\xbb\x00x\n"), bom(2, true));
    let split = [&b"\xef\xbb\x00"[..], &[b' '; 4092], b"\xbf\x1e1\n"].concat();
    assert_eq!(one(&split), bom(2, true));
    let files = [(None, b"\xef".to_vec()), (None, b"\x00x".to_vec())];
    assert_eq!(bom_prefix(&files), bom(1, true));
    let across = [
        (None, b"\xef\xbb".to_vec()),
        (None, b"\xbf\x1e1\n".to_vec()),
    ];
    assert_eq!(bom_prefix(&across), bom(3, false));
    // Without a NUL, as before.
    assert_eq!(one(b"\xef\xbb\xbf\x1e1\n"), bom(3, false));
    assert_eq!(one(b"\xef1"), bom(1, true));
    assert_eq!(one(b"\x1e1"), bom(0, false));
}

/// [`SeqStreamWalk::values`] over the given sources.
fn walk_values(sources: &[&[u8]], slurp: bool) -> Vec<(usize, usize)> {
    let owned: Vec<(Option<usize>, Vec<u8>)> = sources.iter().map(|s| (None, s.to_vec())).collect();
    walk_stream(&owned, slurp, &mut |_| {}).values
}

/// The decoded texts of the values that survive for one single-source
/// stream, the way `build_seq_values` slices them in production.
fn seq_value_texts(input: &[u8], slurp: bool) -> Vec<String> {
    walk_values(&[input], slurp)
        .into_iter()
        .map(|(start, end)| String::from_utf8(input[start..end].to_vec()).unwrap())
        .collect()
}

/// #2653: values are committed only after the scan call which completed
/// them has succeeded. Whitespace commits `1` before a malformed object;
/// a comma instead causes the same scan call to fail, so it is discarded.
#[test]
fn values_follow_jq_recovery_2653() {
    for slurp in [false, true] {
        assert_eq!(walk_values(&[b"\x1e1 {invalid\n"], slurp), vec![(1, 2)]);
        assert_eq!(walk_values(&[b"\x1e1,2\n"], slurp), vec![(3, 4)]);
        assert_eq!(walk_values(&[b"\x1e1-2\n"], slurp), vec![]);
        assert_eq!(walk_values(&[b"\x1e5-3 7\n"], slurp), vec![(5, 6)]);
    }
}

/// jq 1.7.1's non-slurp `--seq` driver ended the *entire* stream
/// silently at the first empty record of its own final `fgets` buffer
/// (#2998); jq 1.8.2 reads every record (#7718), and so does the walk.
/// Every row is `/opt/homebrew/bin/jq` 1.8.2's (1.7.1 printed nothing for
/// each, and no warning).
#[test]
fn an_empty_record_in_the_last_buffer_does_not_end_the_stream_7718() {
    for (input, values) in [
        (&b"\x1e\x1etrue"[..], &["true"][..]),
        (b"\x1e\x1e\"s\"", &["\"s\""]),
        (b"\x1e \x1e{}", &["{}"]),
        (b"\x1e\n\x1etrue", &["true"]),
        (b"\x1e1\n\x1etrue", &["1", "true"]),
        (b"\x1e1\n\x1e\x1e\"abc", &["1"]),
        (b"\x1e\x1e5", &[]),
    ] {
        assert_eq!(seq_value_texts(input, false), values, "input: {input:?}");
    }
    // What the EOF branch reports is reported: 1.7.1 never reached it here.
    assert_warnings(
        b"\x1e\x1e5",
        &["Potentially truncated top-level numeric value at EOF at line 1, column 3"],
    );
    assert_warnings(
        b"\x1e1\n\x1e\x1e\"abc",
        &["Unfinished string at EOF at line 2, column 6"],
    );
    assert_warnings(b"\x1e1\n\x1etrue", &[]);
}

/// An earlier value or error in the same buffer never mattered, and
/// still does not.
#[test]
fn an_empty_record_after_a_value_in_the_same_buffer_is_read_past_2998() {
    assert_eq!(seq_value_texts(b"\x1e1 \x1etrue", false), vec!["1", "true"]);
    assert_eq!(
        seq_value_texts(b"\x1e{}\x1etrue", false),
        vec!["{}", "true"]
    );
    assert_eq!(
        seq_value_texts(b"\x1e\"a\"\x1etrue", false),
        vec!["\"a\"", "true"]
    );
    // The first event is an *error* (truncated `1`).
    assert_eq!(
        seq_value_texts(b"\x1e1\x1e2 \x1etrue", false),
        vec!["2", "true"]
    );
}

/// Controls: a trailing newline, which empties jq 1.7.1's final buffer
/// too, so both releases read these alike.
#[test]
fn a_trailing_newline_reads_alike_in_both_releases_2998() {
    assert_eq!(seq_value_texts(b"\x1e\x1etrue\n", false), vec!["true"]);
    assert_eq!(
        seq_value_texts(b"\x1e\x1etrue\n\x1e5\n", false),
        vec!["true", "5"]
    );
}

/// `-s` reads alike in both releases: jq 1.7.1's `has_more` kept its read
/// loop going past the empty record too.
#[test]
fn an_empty_record_under_slurp_is_read_past_2998() {
    assert_eq!(seq_value_texts(b"\x1e\x1etrue", true), vec!["true"]);
    assert_eq!(
        warnings_slurp(&[b"\x1e1\n\x1e\x1e\"abc"]),
        ["Unfinished string at EOF at line 2, column 6"],
    );
}

fn warnings_slurp(sources: &[&[u8]]) -> Vec<String> {
    let owned: Vec<(Option<usize>, Vec<u8>)> = sources.iter().map(|s| (None, s.to_vec())).collect();
    let mut got = Vec::new();
    walk_stream(&owned, true, &mut |w| {
        got.push(
            w.strip_prefix("jq: ignoring parse error: ")
                .expect("every warning carries jq's prefix")
                .to_string(),
        );
    });
    got
}

fn position_lost(sources: &[&[u8]]) -> bool {
    let owned: Vec<(Option<usize>, Vec<u8>)> = sources.iter().map(|s| (None, s.to_vec())).collect();
    slurp_eof_position_lost(&owned)
}

/// `--seq -s`'s EOF-location rule, on the shapes #2947 tabulated and the
/// same-call exit #3003 adds. Every row is jq 1.7.1's own answer
/// (`(at file:N)` = kept, `(at <unknown>)` = lost); the CLI tests pin
/// the rendered line, this pins the walk's answer without a process
/// spawn.
#[test]
fn slurp_position_is_lost_exactly_when_jqs_terminal_call_returns_an_error_2947_3003() {
    // #2947: an error in the final buffer, or at EOF, loses it; one an
    // earlier refill can recover from does not.
    for (stream, lost) in [
        (&b"\x1e[0,]"[..], true),
        (b"\x1e[0,]\n", false),
        (b"\x1e0\x1e", true),
        (b"\x1e0\x1e\n", false),
        (b"\x1e\"unterm\n", true),
        (b"\x1e1\n\x1e[0,]", true),
        (b"\x1e1\n\x1e[0,]\n", false),
        (b"", true),
        (b"1\n", true),
        (b"\xef\xbb\xbf", true),
    ] {
        assert_eq!(position_lost(&[stream]), lost, "{stream:?}");
    }
    // #3003: the final buffer's last byte completing a value ends the
    // terminal call before its EOF branch -- unless an error in that
    // buffer already returned early, or the buffer is empty.
    for (stream, lost) in [
        (&b"\x1e1{"[..], false),
        (b"\x1e1[", false),
        (b"\x1etrue{", false),
        (b"\x1etrue\"", false),
        (b"\x1e1 2{", false),
        (b"\x1e1 \x1e2{", false),
        (b"\x1e1\n\x1e2{", false),
        (b"\x1e1}\n\x1e2{", false),
        (b"\xef\xbb\xbf\x1e1{", false),
        // Value completed before the last byte: `{` is scanned in-call.
        (b"\x1e\"a\"{", true),
        (b"\x1e{}{", true),
        (b"\x1e[1]{", true),
        (b"\x1e1 {", true),
        // An error in the final buffer.
        (b"\x1e[0,]\x1e1{", true),
        (b"\x1e1\x1e{", true),
        (b"\x1e1{\x1e", true),
        (b"\x1e1{\"", true),
        // The issue's own controls.
        (b"\x1e1{ ", true),
        (b"\x1e1{\n", true),
        (b"\x1e1}", true),
        (b"\x1e{", true),
        // Nothing unfinished at all.
        (b"\x1etrue", false),
        (b"\x1e1{}", false),
        (b"\x1e1{ \x1e", false),
    ] {
        assert_eq!(position_lost(&[stream]), lost, "{stream:?}");
    }
    // The final buffer must be non-empty: at exactly 4095 bytes `fgets`
    // fills its buffer and an empty one follows.
    let padded = |spaces: usize| {
        let mut v = b"\x1e".to_vec();
        v.extend(std::iter::repeat_n(b' ', spaces));
        v.extend_from_slice(b"1{");
        v
    };
    assert!(!position_lost(&[&padded(4094 - 3)]));
    assert!(position_lost(&[&padded(4095 - 3)]));
    assert!(!position_lost(&[&padded(4096 - 3)]));
    assert!(position_lost(&[&padded(8190 - 3)]));
    assert!(!position_lost(&[&padded(8191 - 3)]));
    // Multi-file: the final buffer is the last file's; an earlier
    // file's newline-free tail is partial and joins it.
    assert!(!position_lost(&[b"\x1e1", b"{"]));
    assert!(position_lost(&[b"\x1e1{", b""]));
    assert!(position_lost(&[b"\x1e1{", b" "]));
    assert!(position_lost(&[b"\x1e1{", b"\x1e2{"]));
    assert!(!position_lost(&[b"\x1e1{", b"}"]));
    assert!(!position_lost(&[b"\x1e[0,]", b""]));
}

/// The #3003 answer is read off the same walk as the diagnostics and
/// the values: keeping the position changes neither the warning's text
/// nor the values. Under `-s` jq 1.8.2 reports it in the reading call
/// (#7718), as the non-slurp walk does.
#[test]
fn final_byte_rule_leaves_warnings_and_values_alone_3003() {
    assert_eq!(
        warnings_slurp(&[b"\x1e1{"]),
        ["Unfinished JSON term at EOF at line 1, column 3"],
    );
    assert_eq!(
        warnings(&[b"\x1e1{"]),
        ["Unfinished JSON term at EOF at line 1, column 3"],
    );
    assert_eq!(seq_value_texts(b"\x1e1{", true), vec!["1"]);
    assert_eq!(seq_value_texts(b"\x1e1{", false), vec!["1"]);
}

/// #7718: jq 1.8.2's slurp loop reads the empty buffer after the last bytes before it hands the
/// array on, so the EOF warning is the reading call's, before the program runs, whatever the
/// last byte completed. jq 1.7.1 raised it in the call after when the last byte yielded a value
/// (#3201: the first group, printed after `error("x")`'s line). Captured from
/// `/opt/homebrew/bin/jq` 1.8.2 as `--seq -s 'error("x")'`.
#[test]
fn slurp_reports_the_eof_warning_in_the_reading_call_7718() {
    for (input, warning) in [
        (
            &b"\x1e1{"[..],
            "Unfinished JSON term at EOF at line 1, column 3",
        ),
        (
            b"\x1etrue\"",
            "Unfinished string at EOF at line 1, column 6",
        ),
        (b"\x1e1\"", "Unfinished string at EOF at line 1, column 3"),
        (
            b"\x1e1 2{",
            "Unfinished JSON term at EOF at line 1, column 5",
        ),
        (
            b"\x1e\"a\"{",
            "Unfinished JSON term at EOF at line 1, column 5",
        ),
        (
            b"\x1e1 {",
            "Unfinished JSON term at EOF at line 1, column 4",
        ),
        (
            b"\x1e[1]{",
            "Unfinished JSON term at EOF at line 1, column 5",
        ),
    ] {
        assert_eq!(warnings_slurp(&[input]), [warning], "{input:?}");
    }
    assert_eq!(
        warnings_slurp(&[b"\x1e1{\x1e1{"]),
        [
            "Truncated value at line 1, column 4",
            "Unfinished JSON term at EOF at line 1, column 6"
        ]
    );
}

/// [`final_buffer_start`]'s own boundary arithmetic, which places jq
/// 1.7.1's final buffer for the positions (#7607): `fgets` stops at a
/// newline *or* after 4095 bytes, whichever comes first. What is read
/// does not hang off it any more (#7718): jq 1.7.1 dropped `true` from
/// 4094 spaces on (#2998), jq 1.8.2 keeps it at every padding.
#[test]
fn final_buffer_start_matches_jqs_4095_byte_fgets_chunk() {
    let padded = |spaces: usize| {
        let mut v = b"\x1e1\n\x1e".to_vec();
        v.extend(std::iter::repeat_n(b' ', spaces));
        v.extend_from_slice(b"\x1etrue");
        v
    };
    let start = |raw: Vec<u8>| {
        let total = raw.len();
        final_buffer_start(&[(None, raw)], total)
    };
    // The tail (from the second RS on) is `spaces + 6` bytes, starting at 3.
    assert_eq!(start(padded(4088)), 3, "one chunk holds the tail");
    assert_eq!(start(padded(4089)), 3 + 4095, "the tail's last chunk");
    assert_eq!(start(padded(8183)), 3 + 4095, "two chunks hold it");
    assert_eq!(start(padded(8184)), 3 + 2 * 4095);
    for spaces in [4088, 4089, 4093, 4094, 4095, 8188, 8189] {
        assert_eq!(
            seq_value_texts(&padded(spaces), false),
            vec!["1", "true"],
            "{spaces} spaces"
        );
    }
}

/// Multi-file: an earlier file's newline-free tail joins the next file
/// (#3002), and a last file, empty or not, ends nothing early (#7718).
#[test]
fn several_files_read_every_record_2998() {
    let a: &[u8] = b"\x1e\x1etrue"; // no trailing newline
    let b: &[u8] = b"\x1e5\n";
    assert_eq!(
        walk_values(&[a, b], false),
        walk_values(&[a, b], true),
        "a joins b"
    );
    let combined: Vec<u8> = [a, b].concat();
    assert_eq!(
        walk_values(&[a, b], false)
            .into_iter()
            .map(|(s, e)| String::from_utf8(combined[s..e].to_vec()).unwrap())
            .collect::<Vec<_>>(),
        vec!["5"],
        "a's own leading-RS content still joins b and is malformed there"
    );

    let empty: &[u8] = b"";
    let combined: Vec<u8> = [a, empty].concat();
    let kept = |slurp| -> Vec<String> {
        walk_values(&[a, empty], slurp)
            .into_iter()
            .map(|(s, e)| String::from_utf8(combined[s..e].to_vec()).unwrap())
            .collect()
    };
    assert_eq!(kept(false), vec!["true"], "an empty trailing file");
    assert_eq!(kept(false), kept(true));
}

/// Every message template, captured from `/usr/bin/jq` 1.7.1. The
/// three renderings are all here: `at EOF` (real end of input), a
/// bare `(need RS to resync)` (an ordinary byte), and the `Truncated
/// value` collapse (an RS byte).
#[test]
fn templates_match_the_oracle_1723() {
    // Real EOF, mid-value.
    assert_warnings(
        b"\x1e\"abc",
        &["Unfinished string at EOF at line 1, column 5"],
    );
    assert_warnings(
        b"\x1e[1,2\n",
        &["Unfinished JSON term at EOF at line 2, column 0"],
    );
    assert_warnings(
        b"\x1e{\"a\":1",
        &["Unfinished JSON term at EOF at line 1, column 7"],
    );
    assert_warnings(b"\x1etru", &["Invalid literal at EOF at line 1, column 4"]);
    assert_warnings(
        b"\x1e-",
        &["Invalid numeric literal at EOF at line 1, column 2"],
    );
    assert_warnings(
        b"\x1e1e",
        &["Invalid numeric literal at EOF at line 1, column 3"],
    );

    // Mid-buffer, on an ordinary byte.
    assert_warnings(
        b"\x1exyz\n",
        &["Invalid numeric literal at line 2, column 0 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e[1,]",
        &["Expected another array element at line 1, column 5 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e{\"a\":1,}",
        &["Expected another key-value pair at line 1, column 9 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e}",
        &["Unmatched '}' at line 1, column 2 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e]",
        &["Unmatched ']' at line 1, column 2 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e[1 2]",
        &["Expected separator between values at line 1, column 6 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e:",
        &["Expected string key before ':' at line 1, column 2 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e,",
        &["Expected value before ',' at line 1, column 2 (need RS to resync)"],
    );

    // An RS byte, mid-value.
    assert_warnings(
        b"\x1e\"unterminated\x1e\"ok\"\n",
        &["Truncated value at line 1, column 15"],
    );
    assert_warnings(
        b"\x1e[1,2\x1e\"ok\"\n",
        &["Truncated value at line 1, column 6"],
    );
}

/// A container error leaves the stack behind, and the object/array
/// distinction picks the message -- both of these report twice
/// because jq resumes rather than resyncing.
#[test]
fn container_errors_and_their_continuations_1723() {
    assert_warnings(
        b"\x1e{1:2}",
        &[
            "Object keys must be strings at line 1, column 4 (need RS to resync)",
            "Unmatched '}' at line 1, column 6 (need RS to resync)",
        ],
    );
    assert_warnings(
        b"\x1e{\"a\", \"b\"}",
        &[
            "Objects must consist of key:value pairs at line 1, column 6 (need RS to resync)",
            "Unmatched '}' at line 1, column 11 (need RS to resync)",
        ],
    );
    assert_warnings(
        b"\x1e{,}\n",
        &[
            "Expected value before ',' at line 1, column 3 (need RS to resync)",
            "Unmatched '}' at line 1, column 4 (need RS to resync)",
        ],
    );
}

/// Every string-escape category `found_string` can raise.
#[test]
fn string_escape_errors_1723() {
    assert_warnings(
        b"\x1e\"\\q\"",
        &["Invalid escape at line 1, column 5 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e\"\\u00\"",
        &["Invalid \\uXXXX escape at line 1, column 7 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e\"\\uZZZZ\"",
        &["Invalid characters in \\uXXXX escape at line 1, column 9 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e\"\\ud800\"",
        &["Invalid \\uXXXX\\uXXXX surrogate pair escape at line 1, column 9 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e\"\\ud800\\u0041\"",
        &["Invalid \\uXXXX\\uXXXX surrogate pair escape at line 1, column 15 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e\"a\x01b\"",
        &[
            "Invalid string: control characters from U+0000 through U+001F must be escaped at line 1, column 6 (need RS to resync)",
        ],
    );
    // A well-formed surrogate pair is not an error.
    assert_warnings(b"\x1e\"\\ud800\\udc00\" ", &[]);
}

/// jq's number grammar is decNumber's, not RFC 8259's. Getting this
/// wrong swaps "Invalid numeric literal" for "Potentially truncated
/// top-level numeric value" and vice versa.
#[test]
fn number_grammar_is_decnumbers_1723() {
    for accepted in [
        &b"\x1e1."[..],
        b"\x1e.5",
        b"\x1e+1",
        b"\x1e01",
        b"\x1enan",
        b"\x1eNaN0",
        b"\x1esnan",
        b"\x1einf",
        b"\x1e-Infinity",
    ] {
        let got = warnings(&[accepted]);
        assert_eq!(
            got.len(),
            1,
            "expected the truncated-number template for {accepted:?}, got {got:?}"
        );
        assert!(
            got[0].starts_with("Potentially truncated top-level numeric value at EOF"),
            "{accepted:?} should parse as a number, got {got:?}"
        );
    }
    for rejected in [
        &b"\x1e1e"[..],
        b"\x1e1e+",
        b"\x1e-",
        b"\x1e1.2.3",
        b"\x1e0x10",
    ] {
        let got = warnings(&[rejected]);
        assert!(
            got[0].starts_with("Invalid numeric literal at EOF"),
            "{rejected:?} should not parse as a number, got {got:?}"
        );
    }
}

/// `nu` takes jq's keyword path while a bare `n` falls through to the
/// number parser, whatever an earlier token left in the buffer (#7525: jq 1.7.1 read the
/// stale byte, 1.8.2 checks the token's own length first).
#[test]
fn keyword_path_depends_on_the_tokens_second_byte_1723() {
    assert_warnings(b"\x1enul", &["Invalid literal at EOF at line 1, column 4"]);
    assert_warnings(
        b"\x1en",
        &["Invalid numeric literal at EOF at line 1, column 2"],
    );
    // `iu` leaves a `u` at index 1, which jq 1.7.1 measured the following bare `n` against
    // (#1723); 1.8.2 does not read it (#7525), and neither does this.
    assert_warnings(
        b"\x1eiu\"n",
        &[
            "Invalid numeric literal at line 1, column 4 (need RS to resync)",
            "Invalid numeric literal at EOF at line 1, column 5",
        ],
    );
}

/// #6513, #7525: jq decodes a string's escapes in place over its token buffer, so jq 1.7.1's
/// next bare `n` found the second byte of the decoded text at index 1 when that has two or
/// more, and the one the string held there when it has one: a `u` (the escape for `A`) took
/// the keyword path and said "Invalid literal". jq 1.8.2 never reads the byte, so every row is
/// its wording for `\x1e"<string>"\n\x1en\n`: "Invalid numeric literal".
#[test]
fn a_bare_n_after_a_string_is_a_numeric_literal_whatever_it_decoded_to_6513() {
    let bs = '\\';
    let numeric = "Invalid numeric literal at line 3, column 0 (need RS to resync)";
    for (string, expected) in [
        ("a".to_string(), numeric),
        (format!("{bs}n"), numeric),
        // One byte decoded: the `u` of the escape is still at index 1.
        (format!("{bs}u0041"), numeric),
        (format!("{bs}u0000"), numeric),
        // Two or more: index 1 is a byte of the decoded text.
        (format!("x{bs}u0075"), numeric),
        (format!("{bs}u0041a"), numeric),
        (format!("{bs}u0041{bs}u0042"), numeric),
        (format!("{bs}u00e9"), numeric),
        (format!("{bs}u0800"), numeric),
        (format!("{bs}uffff"), numeric),
        (format!("{bs}udc00"), numeric),
        (format!("{bs}udc00x"), numeric),
        (format!("{bs}ud83d{bs}ude00"), numeric),
        // An error leaves what was decoded before it.
        (format!("{bs}u00e9{bs}ud800"), numeric),
        (format!("{bs}u0041{bs}ud800"), numeric),
        (format!("{bs}u00e9{bs}x"), numeric),
        (format!("{bs}u0041{bs}x"), numeric),
        (format!("{bs}u00e9\t"), numeric),
        (format!("{bs}u0041\t"), numeric),
    ] {
        let input = format!("\x1e\"{string}\"\n\x1en\n").into_bytes();
        let got = warnings(&[&input]);
        assert_eq!(
            got.last().map(String::as_str),
            Some(expected),
            "{string}: {got:?}"
        );
    }
}

/// #6513: [`decode_string_in_place`] on its own: the text it decodes to is written from index
/// 0 and the rest of the token is left as it was, so a string that ends in a lone backslash
/// (which the scanner never hands it) is the one fault that stops at the end of the text.
#[test]
fn the_decode_leaves_the_rest_of_the_token_where_it_was_6513() {
    let bs = '\\';
    let decoded = |token: &str| {
        let mut bytes = token.as_bytes().to_vec();
        let result = decode_string_in_place(&mut bytes);
        (result, bytes)
    };
    // The bytes before the first escape decode to themselves; the escape is written over
    // what follows it, and the tail it leaves is the text the token held.
    let (result, bytes) = decoded(&format!("ab{bs}u00e9c"));
    assert_eq!(result, Ok(()));
    assert_eq!(bytes, b"ab\xc3\xa9c0e9c");
    let (result, bytes) = decoded(&format!("{bs}n{bs}t"));
    assert_eq!(result, Ok(()));
    assert_eq!(bytes, b"\n\t\\t");
    let (result, bytes) = decoded("plain");
    assert_eq!((result, bytes), (Ok(()), b"plain".to_vec()));
    // A fault keeps what was decoded before it.
    let (result, bytes) = decoded(&format!("{bs}u00e9{bs}x"));
    assert_eq!(result, Err("Invalid escape"));
    assert_eq!(&bytes[..2], b"\xc3\xa9");
    let (result, _) = decoded("a\x01");
    assert!(result.is_err());
    let (result, _) = decoded(&format!("a{bs}"));
    assert_eq!(result, Err("Expected escape character at end of string"));
}

/// A completed top-level value is handed off and cleared, so trailing
/// garbage is reported on its own rather than as a separator error.
#[test]
fn complete_value_then_garbage_1723() {
    assert_warnings(
        b"\x1e{}extra",
        &["Invalid numeric literal at EOF at line 1, column 8"],
    );
    assert_warnings(
        b"\x1e[1,2]extra",
        &["Invalid numeric literal at EOF at line 1, column 11"],
    );
}

/// The RS collapse spares a pending top-level number, and a
/// mid-buffer error that already fired outranks it.
#[test]
fn rs_collapse_exceptions_1723() {
    assert_warnings(
        b"\x1e1.\x1e\"ok\"\n",
        &["Potentially truncated top-level numeric value at line 1, column 4"],
    );
    assert_warnings(
        b"\x1e[1,]\x1e\"ok\"\n",
        &["Expected another array element at line 1, column 5 (need RS to resync)"],
    );
}

/// Trailing whitespace resolves an otherwise-ambiguous bare number.
#[test]
fn trailing_bare_number_is_ambiguous_only_unterminated_1723() {
    assert_warnings(
        b"\x1e1 2",
        &["Potentially truncated top-level numeric value at EOF at line 1, column 4"],
    );
    assert_warnings(b"\x1e1 2 ", &[]);
}

/// Columns count raw bytes, not characters, and never reset across
/// input files.
#[test]
fn positions_count_bytes_and_span_files_1723() {
    assert_warnings(
        b"\x1e\xff]",
        &["Invalid numeric literal at line 1, column 3 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e\xc3\xa9]",
        &["Invalid numeric literal at line 1, column 4 (need RS to resync)"],
    );
    assert_eq!(
        warnings(&[b"\x1e[1,", b"2\n"]),
        ["Unfinished JSON term at EOF at line 2, column 0"],
    );
}

/// A BOM prefix that never completes is still *consumed*, and it costs
/// jq a `parser_reset` that leaves it reading rather than waiting for
/// an RS byte. Both halves matter: forget the first and every column
/// in the stream shifts, forget the second and the pre-RS content is
/// discarded when jq would have parsed it. Captured from `/usr/bin/jq`
/// 1.7.1, and from jq 1.8.2 where they differ (#7718).
#[test]
fn malformed_bom_is_consumed_and_starts_the_parser_reading_1723() {
    assert_warnings(
        b"\xef\xbb\x1e[1,]\n",
        &["Expected another array element at line 1, column 5 (need RS to resync)"],
    );
    // Read as a record, so this is *not* #1525's abandoned-text
    // template even though the stream holds no RS byte at all: `1` is
    // read. jq 1.7.1 then warned `Potentially truncated top-level numeric
    // value at EOF at line 1, column 3` for the `2`; jq 1.8.2's empty last
    // call resets first, so the `2` and the warning are gone (#7718).
    for input in [&b"\xef\xbb1 2"[..], b"\xef1 2"] {
        assert_warnings(input, &[]);
        assert_eq!(seq_value_texts(input, false), ["1"], "{input:?}");
    }
    // A stream that simply runs out mid-BOM is not malformed -- jq is
    // still waiting for the rest of it, and has consumed no content.
    for input in [&b"\xef"[..], b"\xef\xbb"] {
        assert_warnings(
            input,
            &["Unfinished abandoned text at EOF at line 1, column 0"],
        );
    }
}

/// After a malformed BOM jq's parser is wiped at the top of every
/// `jv_parser_next`, so it never carries state across a value, a
/// newline, or the end of input. All captured from `/usr/bin/jq` 1.7.1.
#[test]
fn malformed_bom_wipes_the_parser_on_every_read_1723() {
    // Emitting `9` drops the string opened in the same breath, so the
    // next line's `-si-` is read as a token rather than swallowed.
    assert_warnings(
        b"\xef\x1exl+uita[9\"-si-\n",
        &[
            "Invalid numeric literal at line 1, column 9 (need RS to resync)",
            "Invalid numeric literal at line 2, column 0 (need RS to resync)",
        ],
    );
    // A newline does the same: the unterminated string ends with the
    // line instead of eating the rest of the stream.
    assert_warnings(
        b"\xef\x1e:\"[:x:0r.\\ {\n:s-\\ba\n",
        &[
            "Expected string key before ':' at line 1, column 2 (need RS to resync)",
            "Expected string key before ':' at line 2, column 1 (need RS to resync)",
            "Invalid numeric literal at line 3, column 0 (need RS to resync)",
        ],
    );
    // And the wipe reaches the empty final buffer a newline-terminated
    // stream produces, so no `at EOF` report survives at all.
    assert_warnings(
        b"\xef\x1er  -{\"f+\n",
        &[
            "Invalid numeric literal at line 1, column 3 (need RS to resync)",
            "Invalid numeric literal at line 1, column 6 (need RS to resync)",
        ],
    );
}

/// #3002: the malformed-BOM `parser_reset` fires at every *source*
/// boundary too -- jq refills its reader one file at a time, and each
/// refill costs the same wipe the model already applies per value/
/// newline/error. A partial BOM like `EF BF` that fails mid-buffer
/// (`EF BF` then RS still reporting `Truncated value`) instead
/// vanishes when the RS byte opens the *next* source. All captured
/// from `/usr/bin/jq` 1.7.1.
#[test]
fn malformed_bom_resets_at_source_boundaries_3002() {
    // Headline: `EF BF` alone in the first source, RS opening the next
    // -- no warning, where the same bytes in one buffer fail.
    assert_eq!(warnings(&[b"\xef\xbf", b"\x1e"]), Vec::<String>::new());
    // An empty trailing source still costs jq the refill and its reset.
    assert_eq!(warnings(&[b"\xef\xbf", b""]), Vec::<String>::new());
    // A boundary landing *inside* the still-undecided BOM prefix costs a reset
    // too, but nothing has been scanned yet when it fires, so it's a no-op:
    // `BF` is still scanned fresh as the first token of the stream, and the RS
    // in the same source still truncates it -- identical to the single-buffer
    // control below (confirmed live: jq 1.7.1 prints the same warning here).
    assert_eq!(
        warnings(&[b"\xef", b"\xbf\x1e"]),
        ["Truncated value at line 1, column 2"]
    );
    // Control: the same bytes in one buffer still report the truncation.
    assert_eq!(
        warnings(&[b"\xef\xbf\x1e"]),
        ["Truncated value at line 1, column 2"]
    );
    // Control: a *complete* BOM never sets `resets_per_call`, so a
    // source boundary is not a wipe there -- matches one-file behavior.
    assert_eq!(
        warnings(&[b"\xef\xbb\xbf", b"\x1e]"]),
        ["Unmatched ']' at line 1, column 2 (need RS to resync)"]
    );
}

/// The same boundary reset belongs on the value walk: without it,
/// `EF BF`'s dangling `BF` deranges the next source's first record into
/// being dropped entirely -- `--seq -s '.'` over two sources `EF BF`
/// then `1 ` yields `[1]` in real jq and nothing in one buffer.
#[test]
fn malformed_bom_value_walk_resets_at_source_boundaries_3002() {
    // jq swallows the `EF`; the dangling `BF` is left for the walk.
    // Source `a`'s exclusive end is the boundary (`b` starts there).
    assert_eq!(walk_values(&[b"\xef\xbf", b"1 \n"], true), vec![(2, 3)]);
    // Same bytes in one buffer: `BF` derails and the record is dropped.
    assert_eq!(walk_values(&[b"\xef\xbf1 \n"], true), vec![]);
}

/// #3247: the values come from the raw bytes, so no UTF-8 substitution
/// can rewrite what the reader decides on. Outside a string, jq-style
/// substitution of `\xe0\x1e` up to the `"` folds the RS into one
/// U+FFFD; a walk over that lost `"a"`. Ranges index the raw stream,
/// BOM bytes included. Captured from `/usr/bin/jq` 1.7.1.
#[test]
fn values_are_ranges_into_the_raw_stream_3247() {
    // Both modes: none of these reaches #2998's drop, so they agree.
    let texts = |sources: &[&[u8]]| -> Vec<Vec<u8>> {
        let raw: Vec<u8> = sources.concat();
        let slurped = walk_values(sources, true);
        assert_eq!(walk_values(sources, false), slurped, "{sources:?}");
        slurped
            .into_iter()
            .map(|(start, end)| raw[start..end].to_vec())
            .collect()
    };
    assert_eq!(texts(&[b"\xe0\x1e\"a\"\n"]), [b"\"a\"".to_vec()]);
    assert_eq!(
        texts(&[b"\x1e1\n\xe0\x1e\"a\"\n"]),
        [b"1".to_vec(), b"\"a\"".to_vec()]
    );
    assert_eq!(texts(&[b"\xef\xbb\xe0 \"a\""]), [b"\"a\"".to_vec()]);
    // An invalid byte inside a string stays in the range, raw.
    assert_eq!(
        texts(&[b"\xef\xbb\xbf\x1e\"\xff\"\n"]),
        [b"\"\xff\"".to_vec()]
    );
    // BOM prefixes split across sources, with empty sources around
    // them: the ranges still count the BOM bytes. Captured from jq as
    // files.
    assert_eq!(texts(&[b"\xef", b"\xbb1 2"]), [b"1".to_vec()]);
    assert_eq!(texts(&[b"\xef", b"", b"\xbb1 2"]), [b"1".to_vec()]);
    assert_eq!(texts(&[b"\xef\xbb", b"\xbf\x1e1\n"]), [b"1".to_vec()]);
    assert_eq!(texts(&[b"", b"\xef\xbb\xbf\x1e1\n"]), [b"1".to_vec()]);
}

/// #3200: with a malformed BOM, jq resets at *every* `fgets` refill,
/// including one after a full 4095-byte chunk with no newline, and an
/// empty final buffer (a stream filling its last chunk exactly) wipes
/// the EOF report just as a trailing newline does. Rows are the issue's
/// three, captured from `/usr/bin/jq` 1.7.1 as `--seq -s 'error("x")'`,
/// and from jq 1.8.2 where they differ (#7718).
#[test]
fn malformed_bom_resets_at_every_fgets_refill_3200() {
    let padded = |head: &[u8], pad: usize, tail: &[u8]| -> Vec<u8> {
        let mut v = head.to_vec();
        v.resize(head.len() + pad, b' ');
        v.extend_from_slice(tail);
        v
    };
    // 4095 bytes: the chunk fills exactly, an empty final buffer
    // follows, and its reset wipes the `{`: no warning, position kept.
    let exact = padded(b"\xef\xbb{", 4092, b"");
    assert_eq!(exact.len(), 4095);
    assert_eq!(warnings_slurp(&[&exact]), Vec::<String>::new());
    assert!(!position_lost(&[&exact]));
    // 4096 bytes: the refill at 4095 resets before the last space.
    let over = padded(b"\xef\xbb{", 4093, b"");
    assert_eq!(warnings_slurp(&[&over]), Vec::<String>::new());
    assert!(!position_lost(&[&over]));
    // The reverse: the refill drops the open string and the trailing `"`
    // opens a new one, which jq 1.7.1's EOF branch reported (`Unfinished
    // string at EOF at line 1, column 4094`, position lost). jq 1.8.2 reads
    // one more, empty, buffer, whose reset wipes it: no warning, `file:0`.
    let reopened = padded(b"\xef\xbb\"a", 4091, b"\"");
    assert_eq!(reopened.len(), 4096);
    assert_eq!(warnings_slurp(&[&reopened]), Vec::<String>::new());
    assert!(!position_lost(&[&reopened]));
    // Control: without a malformed BOM there is no reset at a refill.
    let plain = padded(b"\x1e{", 4093, b"");
    assert_eq!(
        warnings_slurp(&[&plain]),
        ["Unfinished JSON term at EOF at line 1, column 4095"]
    );
}

/// #3200: the refill boundaries are the later sources' starts plus, with
/// `size_limit`, each full chunk's end that is not a newline or its
/// source's own end; the count restarts at each source.
#[test]
fn refill_boundaries_restart_per_source_3200() {
    let bounds = |sources: &[Vec<u8>], size_limit| {
        let owned: Vec<(Option<usize>, Vec<u8>)> =
            sources.iter().map(|s| (None, s.clone())).collect();
        refill_boundaries(&owned, size_limit)
    };
    let spaces = |n| vec![b' '; n];
    assert_eq!(bounds(&[spaces(4095)], true), Vec::<usize>::new());
    assert_eq!(bounds(&[spaces(4096)], true), vec![4095]);
    assert_eq!(bounds(&[spaces(8191)], true), vec![4095, 8190]);
    // A newline inside the first 4095 bytes ends that chunk early.
    let mut nl = spaces(5000);
    nl[10] = b'\n';
    assert_eq!(bounds(&[nl], true), vec![11 + 4095]);
    // A full chunk ending on its newline needs no entry.
    let mut full_nl = spaces(5000);
    full_nl[4094] = b'\n';
    assert_eq!(bounds(&[full_nl], true), Vec::<usize>::new());
    // A later source's start, and its own count restarting there.
    assert_eq!(
        bounds(&[spaces(100), spaces(4096)], true),
        vec![100, 100 + 4095]
    );
    // A non-final source filling its chunk exactly adds only the next
    // source's start.
    assert_eq!(
        bounds(&[spaces(4095), spaces(4096)], true),
        vec![4095, 4095 + 4095]
    );
    // Without `size_limit`, only the source starts (#3002).
    assert_eq!(
        bounds(&[spaces(4096), spaces(10), spaces(0)], false),
        vec![4096, 4106]
    );
}

/// #3250: each value's `(source index, line)` is where jq's reader stood
/// when it yielded the value -- the yielding byte's file, and the
/// newlines of every `fgets` chunk read by then, including the whole
/// chunk holding that byte. Captured from `/usr/bin/jq` 1.7.1 as
/// `[., input_filename, input_line_number]` over the same files.
#[test]
fn value_locations_follow_the_yielding_byte_3250() {
    let locations = |sources: &[&[u8]]| {
        let owned: Vec<(Option<usize>, Vec<u8>)> =
            sources.iter().map(|s| (None, s.to_vec())).collect();
        walk_stream(&owned, false, &mut |_| {}).locations
    };
    // `"x"` yields on its own closing quote, at the end of the first
    // file; `1` yields on the newline after it, in the second.
    assert_eq!(locations(&[b"\x1e\"x\"", b" 1\n"]), vec![(0, 0), (1, 1)]);
    // `1` ending the first file yields on the space opening the second.
    assert_eq!(locations(&[b"\x1e1", b" \n\x1e2\n"]), vec![(1, 1), (1, 2)]);
    // The whole chunk holding the yielding byte is read first, so its
    // newline counts though it comes after the value.
    assert_eq!(locations(&[b"\x1e\"x\"1\x1e}b\na "]), vec![(0, 1)]);
    // A value yielded by the EOF branch is named after the last source,
    // with all of its newlines -- even an empty one.
    assert_eq!(locations(&[b"\x1e\ntrue"]), vec![(0, 1)]);
    assert_eq!(locations(&[b"\x1e\ntrue", b""]), vec![(1, 0)]);
    assert_eq!(locations(&[b"\x1e\ntrue", b"\n\n"]), vec![(1, 1)]);
    // A value completed at a full 4095-byte chunk's end is yielded
    // before the chunk holding its newline is read.
    let mut full = b"\xef\xbb[".to_vec();
    full.resize(4094, b' ');
    full.extend_from_slice(b"]\n");
    assert_eq!(locations(&[&full]), vec![(0, 0)]);
}

/// One leading BOM is consumed without advancing the column, and only
/// at the stream's start -- an empty leading source does not use it up.
#[test]
fn bom_is_consumed_but_not_counted_1723() {
    assert_warnings(
        b"\xef\xbb\xbf\x1e}",
        &["Unmatched '}' at line 1, column 2 (need RS to resync)"],
    );
    assert_eq!(
        warnings(&[b"", b"\xef\xbb\xbf\x1e}"]),
        ["Unmatched '}' at line 1, column 2 (need RS to resync)"],
    );
    // A second BOM is ordinary content.
    assert_warnings(
        b"\xef\xbb\xbf\x1e\xef\xbb\xbf]",
        &["Invalid numeric literal at line 1, column 5 (need RS to resync)"],
    );
}

#[test]
fn depth_limit_matches_jq_1723() {
    let mut input = vec![ASCII_RS];
    input.extend(std::iter::repeat_n(b'[', 300));
    assert_eq!(
        warnings(&[&input]),
        [
            "Exceeds depth limit for parsing at line 1, column 258 (need RS to resync)".to_string(),
            "Unfinished JSON term at EOF at line 1, column 301".to_string(),
        ],
    );
}

/// The remaining `parse_token` categories, each needing a value already
/// in hand when the structural byte arrives -- which only happens
/// inside a container, since a completed top-level value is handed off
/// and cleared before the next byte is read.
#[test]
fn structural_errors_needing_a_pending_value_1723() {
    assert_warnings(
        b"\x1e[1[",
        &["Expected separator between values at line 1, column 4 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e[1:",
        &["':' not as part of an object at line 1, column 4 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e{\"a\"}",
        &["Objects must consist of key:value pairs at line 1, column 6 (need RS to resync)"],
    );
    assert_warnings(
        b"\x1e[}",
        &["Unmatched '}' at line 1, column 3 (need RS to resync)"],
    );
}

/// A token longer than the buffer's initial growth step, and the
/// ordinary two-character escapes -- neither reaches a diagnostic, so
/// what is asserted is that neither invents one.
#[test]
fn long_tokens_and_plain_escapes_1723() {
    // 256 exactly fills the buffer's first growth step, which is the
    // one length at which `check_literal`'s own NUL write has to grow
    // it again; 300 then exercises a second growth during scanning.
    for (digits, column) in [(256usize, 257usize), (300, 301)] {
        let mut input = vec![ASCII_RS];
        input.extend(std::iter::repeat_n(b'9', digits));
        assert_eq!(
            warnings(&[&input]),
            [format!(
                "Potentially truncated top-level numeric value at EOF at line 1, column {column}"
            )],
        );
    }
    assert_warnings(b"\x1e\"a\\nb\\t\\\\\\/\\\"\\b\\f\\rc\"", &[]);
}

/// #1525's template, reached through the model rather than
/// `seq_no_rs_byte_warning`: with no RS byte anywhere, jq's parser is
/// still waiting for one when EOF arrives. The wired call site routes
/// this case to #1525's helper instead, so the two never both fire.
#[test]
fn no_rs_byte_anywhere_abandons_at_eof_1723() {
    assert_warnings(
        b"1 2",
        &["Unfinished abandoned text at EOF at line 1, column 3"],
    );
    // Newlines still advance the line counter while waiting for an RS.
    assert_warnings(b"junk\nmore\x1e\"ok\"\n", &[]);
}

/// Content before the first RS byte is discarded without a word: jq's
/// `--seq` parser starts out waiting for one.
#[test]
fn content_before_the_first_rs_is_silent_1723() {
    assert_warnings(b"garbage\x1e\"ok\"\n", &[]);
    assert_warnings(b"\x1e\"ok\"\n", &[]);
    assert_warnings(b"\x1e{\"a\": [1, 2]}\n", &[]);
}

/// A small xorshift, so the generated streams below are the same on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// The tokens a clean record is made of: every kind that writes index 1 of jq's token buffer
/// and every kind that does not ([`token_byte_after`]).
const CLEAN_TOKENS: &[&str] = &[
    "null",
    "true",
    "false",
    "1",
    "12",
    "-3.5e2",
    "\"\"",
    "\"a\"",
    "\"bus\"",
    "\"\\u0041\"",
    "\"x\\u0075\"",
    "\"\\n\"",
    "\"\\u00e9\"",
    "\"q\\\"u\"",
    "\"\\\\\"",
    "{}",
    "[]",
];

/// One clean record, `RS value LF`, sometimes spanning lines.
fn clean_record(rng: &mut Rng) -> String {
    let mut value = String::new();
    let width = rng.below(4);
    if width == 0 {
        value.push_str(rng.pick(CLEAN_TOKENS));
    } else if rng.below(2) == 0 {
        value.push('[');
        for i in 0..width {
            if i > 0 {
                value.push_str(if rng.below(3) == 0 { ",\n " } else { "," });
            }
            value.push_str(rng.pick(CLEAN_TOKENS));
        }
        value.push(']');
    } else {
        value.push('{');
        for i in 0..width {
            if i > 0 {
                value.push(',');
            }
            value.push_str(rng.pick(&["\"k\"", "\"\"", "\"\\u0075\"", "\"nu\""]));
            value.push(':');
            value.push_str(rng.pick(CLEAN_TOKENS));
        }
        value.push('}');
    }
    format!("\x1e{value}\n")
}

/// The tail of a stream after its clean records: what a record that is not plain can hold, a bare
/// `n` most of all (it reads the stale byte), RS bytes where a reader is in the final buffer, and
/// clean records after them.
fn tail(rng: &mut Rng) -> Vec<u8> {
    let pieces = [
        "\x1en\n",
        "\x1e[n]\n",
        "\x1enul\n",
        "\x1e1 2\n",
        "\x1e{\"a\":1\n",
        "\x1e\"open\n",
        "\x1e12.5",
        "\x1e",
        "\x1e\x1e",
        "garbage\n",
        "\n\n",
        "\x1enan\n",
        "\x1e[1,]\n",
        "\x1e}\n",
        "\x1etrue",
        " ",
        "\x1e\"\\u0041\"\n",
    ];
    let mut text = String::new();
    for _ in 0..=rng.below(5) {
        if rng.below(3) == 0 {
            text.push_str(&clean_record(rng));
        } else {
            text.push_str(rng.pick(&pieces));
        }
    }
    text.into_bytes()
}

/// What a walk of one stream answers that a run shows: every warning, and each value's text
/// with the line jq names for it.
fn walked(stream: &[u8]) -> (Vec<String>, Vec<(String, usize)>) {
    let sources = vec![(None, stream.to_vec())];
    let mut warnings = Vec::new();
    let walk = walk_stream(&sources, false, &mut |w| warnings.push(w.to_string()));
    let values = walk
        .values
        .iter()
        .zip(&walk.locations)
        .map(|(&(start, end), &(_, line))| {
            (
                String::from_utf8_lossy(&stream[start..end]).into_owned(),
                line,
            )
        })
        .collect();
    (warnings, values)
}

/// #7164: the rest of a stream after its clean records, walked as [`resumed_stream`] with the byte
/// [`token_byte_after`] finds, gives the warnings, values and lines that the walk of the whole stream
/// gives after those records. The streams hold every kind of token before a bare `n`, multi-line
/// records, and tails that reach the end-of-stream drop (#2998) and the EOF branch.
#[test]
fn a_resumed_walk_reads_the_rest_of_the_stream_as_the_whole_walk_7164() {
    let mut rng = Rng(0x7164_7164);
    for case in 0..4000 {
        let records: String = (0..=rng.below(6)).map(|_| clean_record(&mut rng)).collect();
        let rest = tail(&mut rng);
        let whole = [records.as_bytes(), &rest].concat();
        let (whole_warnings, whole_values) = walked(&whole);
        let clean_values = walked(records.as_bytes()).1.len();
        seed_token_byte(token_byte_after(records.as_bytes()));
        let lines = records.bytes().filter(|&b| b == b'\n').count();
        let resumed = walked(&resumed_stream(lines, rest.clone()));
        // #7260: the same with a front of one line break that counts the rest.
        let (counted, base) = resumed_stream_counted(lines, rest.clone());
        seed_line_base(base);
        let resumed_counted = walked(&counted);
        seed_line_base(0);
        seed_token_byte(None);
        let want = (whole_warnings, whole_values[clean_values..].to_vec());
        assert_eq!(
            resumed,
            want,
            "case {case}: {records:?} then {:?}",
            String::from_utf8_lossy(&rest)
        );
        assert_eq!(
            resumed_counted,
            want,
            "counted, case {case}: {records:?} then {:?}",
            String::from_utf8_lossy(&rest)
        );
    }
}

/// #7164: [`token_byte_after`] is the byte the reader's own buffer holds at index 1 once it has read
/// the records, whenever a token wrote there; when none did, the buffer holds nothing there or a 0.
#[test]
fn the_token_byte_is_the_readers_own_7164() {
    let mut rng = Rng(0x1e1e_7164);
    for case in 0..4000 {
        let records: String = (0..=rng.below(4)).map(|_| clean_record(&mut rng)).collect();
        // A record that draws a warning first: its reset leaves the token buffer alone.
        let warned = std::cell::Cell::new(0);
        let mut emit = |_: &str, _: usize| warned.set(warned.get() + 1);
        let mut reader = Reader::new(bom_prefix(&[]), &mut emit);
        reader.run(format!("\x1e}}\n{records}").as_bytes(), 0, &[]);
        let held = reader.token_buf.get(1).copied();
        assert_eq!(warned.get(), 1, "case {case}: {records:?}");
        match token_byte_after(records.as_bytes()) {
            Some(byte) => assert_eq!(held, Some(byte), "case {case}: {records:?}"),
            None => assert!(matches!(held, None | Some(0)), "case {case}: {records:?}"),
        }
    }
    // A string whose text decodes to one byte leaves the second byte it held.
    assert_eq!(token_byte_after(b"\x1e\"\\u0041\"\n"), Some(b'u'));
    assert_eq!(token_byte_after(b"\x1e[\"bus\",\"\"]\n"), Some(b'u'));
    assert_eq!(token_byte_after(b"\x1enull\n\x1e{}\n"), Some(b'u'));
    assert_eq!(token_byte_after(b"\x1e7\n"), Some(0));
    assert_eq!(token_byte_after(b"\x1e[\"a\",{}]\n"), None);
    assert_eq!(resumed_stream(0, b"\x1e1\n".to_vec()), b"\x1e1\n");
    // #7262: room for a tail no allocation can hold is not reserved, rather than abort the process.
    for room in [usize::MAX, usize::MAX - 2, isize::MAX as usize] {
        let front = resumed_front(2, room);
        assert_eq!(front, b"\x1e\n\n", "{room}");
        assert!(front.capacity() < room, "{room}");
    }
    assert!(resumed_front(2, 100).capacity() >= 103);
    assert_eq!(resumed_front(0, usize::MAX), b"");
    assert_eq!(resumed_stream(2, b"\x1e1\n".to_vec()), b"\x1e\n\n\x1e1\n");
}

/// A small deterministic generator for the #7263 sweeps: the same streams on every run.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }

    /// `len` bytes drawn from `alphabet`.
    fn bytes(&mut self, alphabet: &[u8], len: usize) -> Vec<u8> {
        (0..len)
            .map(|_| alphabet[self.below(alphabet.len())])
            .collect()
    }
}

/// #7263: the block search finds what a byte-at-a-time search finds, first and last, at every
/// offset around the head and the block edges, and in no position at all.
#[test]
fn find_byte_and_rfind_byte_agree_with_a_bytewise_search_7263() {
    for len in 0..200 {
        let none = vec![b'a'; len];
        assert_eq!(find_byte(b'\n', &none), None, "len {len}");
        assert_eq!(rfind_byte(b'\n', &none), None, "len {len}");
        for at in 0..len {
            let mut one = none.clone();
            one[at] = b'\n';
            assert_eq!(find_byte(b'\n', &one), Some(at), "len {len} at {at}");
            assert_eq!(rfind_byte(b'\n', &one), Some(at), "len {len} at {at}");
        }
    }
    let mut rng = Lcg(7263);
    for _ in 0..2000 {
        let len = rng.below(400);
        let hay = rng.bytes(b"ab\n\x1e", len);
        for needle in [b'\n', ASCII_RS, b'z'] {
            assert_eq!(
                find_byte(needle, &hay),
                hay.iter().position(|&b| b == needle),
                "{hay:?}"
            );
            assert_eq!(
                rfind_byte(needle, &hay),
                hay.iter().rposition(|&b| b == needle),
                "{hay:?}"
            );
        }
    }
}

/// jq's reader over a stream with no RS it sees, a byte at a time, past the BOM [`bom_prefix`]
/// consumes: `None` where an RS is seen or the BOM is malformed.
fn no_rs_position_bytewise(sources: &[(Option<usize>, Vec<u8>)]) -> Option<(usize, usize)> {
    let bom = bom_prefix(sources);
    if bom.malformed {
        return None;
    }
    let (mut line, mut column) = (1usize, 0usize);
    for (at, &b) in sources.iter().flat_map(|(_, raw)| raw.iter()).enumerate() {
        if at < bom.consumed {
            continue;
        }
        if b == ASCII_RS {
            return None;
        }
        if b == b'\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    Some((line, column))
}

/// #7260: [`NoRsScan`] fed a source in pieces of any size, each read up to where it says and the
/// rest kept in front of the next piece (as the windowed route reads a file), stands where it does
/// fed each source whole, and where jq's reader stands counted a byte at a time: over BOM
/// prefixes of every kind, NULs in reads with and without a newline, lines longer than one of
/// jq's reads, and RS bytes seen and hidden.
#[test]
fn no_rs_scan_in_pieces_is_the_bytewise_count_7260() {
    let prefixes: [&[u8]; 6] = [
        b"",
        b"\xEF",
        b"\xEF\xBB",
        b"\xEF\xBB\xBF",
        b"\xEF\xBBx",
        b"\xEFx",
    ];
    let mut rng = Lcg(7260);
    for prefix in prefixes {
        for round in 0..300 {
            let mut stream = prefix.to_vec();
            // Lines longer than one read (JQ_READER.read_len), and an RS or NUL now and then.
            let len = rng.below(if round % 3 == 0 {
                3 * JQ_READER.read_len
            } else {
                40
            });
            let alphabet: &[u8] = match round % 5 {
                0 => b"ab\n",
                1 => b"aaaaaaaaab\n\0",
                2 => b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaab\0\x1e\n",
                // Lines of thousands of bytes, with a NUL in some of their reads.
                3 => &[b'a'; 1500][..],
                _ => b"a\n\0\xEF\xBB\xBF",
            };
            stream.extend(rng.bytes(alphabet, len));
            if round % 5 == 3 {
                for _ in 0..rng.below(4) {
                    let at = prefix.len() + rng.below(len + 1);
                    stream.insert(at, [b'\0', b'\n', ASCII_RS][rng.below(3)]);
                }
            }
            if round % 7 == 0 {
                // A long line with a NUL in its second read and an RS after it, unseen.
                stream.extend(std::iter::repeat_n(b'a', JQ_READER.read_len + 7));
                stream.extend(b"\0x\x1ey");
            }
            let mut sources = Vec::new();
            let mut rest = stream.as_slice();
            while !rest.is_empty() {
                let take = rng.below(rest.len() + 1).max(rng.below(2));
                sources.push((None, rest[..take].to_vec()));
                rest = &rest[take..];
            }
            let want = no_rs_position_bytewise(&sources);
            let mut whole = NoRsScan::default();
            let whole = sources
                .iter()
                .try_for_each(|(_, raw)| whole.feed(raw, true).map(|_| ()))
                .map(|()| whole.position());
            assert_eq!(whole, want, "{sources:?}");
            let mut scan = NoRsScan::default();
            let pieces = sources.iter().try_for_each(|(_, raw)| {
                let mut held = Vec::new();
                let mut rest = raw.as_slice();
                loop {
                    let take = rng.below(rest.len() + 1).max(rng.below(2)).min(rest.len());
                    held.extend_from_slice(&rest[..take]);
                    rest = &rest[take..];
                    let read = scan.feed(&held, rest.is_empty())?;
                    if rest.is_empty() {
                        assert_eq!(read, held.len());
                        return Some(());
                    }
                    // What is left is less than one of jq's reads, which never holds a newline.
                    assert!(held.len() - read < JQ_READER.read_len);
                    assert!(!held[read..].contains(&b'\n'));
                    held.drain(..read);
                }
            });
            assert_eq!(pieces.map(|()| scan.position()), want, "{sources:?}");
        }
    }
}

/// #7263: `advance_position` moves a line and column as a byte-at-a-time count does, from any
/// starting point.
#[test]
fn advance_position_counts_as_a_byte_at_a_time_7263() {
    let mut rng = Lcg(3);
    for _ in 0..2000 {
        let len = rng.below(300);
        let span = rng.bytes(b"aaaaaaa\n", len);
        let (start_line, start_column) = (1 + rng.below(5), rng.below(9));
        let (mut line, mut column) = (start_line, start_column);
        advance_position(&span, &mut line, &mut column);
        let (mut want_line, mut want_column) = (start_line, start_column);
        for &b in &span {
            if b == b'\n' {
                want_line += 1;
                want_column = 0;
            } else {
                want_column += 1;
            }
        }
        assert_eq!((line, column), (want_line, want_column), "{span:?}");
    }
}

/// Everything a walk answers, with each warning and where it was met, for the #7263 sweep.
type WalkAnswers = (
    Vec<(String, usize)>,
    Vec<SeqFault>,
    Vec<(usize, usize)>,
    Vec<(usize, usize)>,
    bool,
);

fn walk_answers(sources: &[(Option<usize>, Vec<u8>)], slurp: bool, faults: bool) -> WalkAnswers {
    let mut warnings = Vec::new();
    let walk = walk_stream_collecting_at(sources, slurp, faults, Tail::Opened, &mut |w, at| {
        warnings.push((w.to_string(), at));
    });
    (
        warnings,
        walk.faults,
        walk.values,
        walk.locations,
        walk.slurp_position_lost,
    )
}

/// #7263: the walk that takes the bytes before an RS a run at a time answers what the walk that
/// took them one at a time answered, over streams that open with text and newlines before
/// their first RS, across sources, behind every BOM prefix (a malformed one keeps the byte at
/// a time), with and without `-s` and the recorded faults.
#[test]
fn discarding_before_an_rs_a_run_at_a_time_answers_as_bytewise_7263() {
    let prefixes: [&[u8]; 4] = [b"", b"\xEF\xBB\xBF", b"\xEF\xBB", b"\xEFx"];
    let mut rng = Lcg(1723);
    for prefix in prefixes {
        for _ in 0..300 {
            let mut stream = prefix.to_vec();
            let lead = rng.below(150);
            stream.extend(rng.bytes(b"ab {}1\"\n", lead));
            let tail = rng.below(60);
            stream.extend(rng.bytes(b"\x1e\x1e1 2[]{}\"a:,\n\n", tail));
            if rng.below(2) == 0 {
                stream.push(b'\n');
            }
            let mut sources = Vec::new();
            let mut rest = stream.as_slice();
            loop {
                let take = if rng.below(3) == 0 {
                    rest.len()
                } else {
                    rng.below(rest.len() + 1)
                };
                sources.push((None, rest[..take].to_vec()));
                rest = &rest[take..];
                if rest.is_empty() {
                    break;
                }
            }
            for slurp in [false, true] {
                for faults in [false, true] {
                    let run = walk_answers(&sources, slurp, faults);
                    let bytewise = discards::bytewise_in(|| walk_answers(&sources, slurp, faults));
                    assert_eq!(run, bytewise, "{sources:?} slurp {slurp} faults {faults}");
                }
            }
        }
    }
}

/// #7320: the test switch is off again after its closure panics, not left on for the rest of
/// the thread.
#[test]
fn the_bytewise_switch_is_off_after_a_panicking_closure_7320() {
    assert!(!discards::bytewise());
    let on_at_the_panic = std::cell::Cell::new(false);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        discards::bytewise_in(|| {
            on_at_the_panic.set(discards::bytewise());
            panic!("closure panics with the switch on");
        });
    }));
    assert!(panicked.is_err());
    assert!(
        on_at_the_panic.get(),
        "the switch was on when the closure panicked"
    );
    assert!(!discards::bytewise());
}

/// #7263: a run long enough to span `fgets` chunks and refill boundaries, before and after the
/// first RS, answers as the byte-at-a-time walk does.
#[test]
fn a_long_discarded_run_answers_as_bytewise_7263() {
    let mut stream = vec![b'x'; 3 * JQ_READER.read_len + 7];
    stream[100] = b'\n';
    stream[JQ_READER.read_len + 3] = b'\n';
    // No newline after the run, so the column of the fault at the end counts every byte of it.
    stream.extend_from_slice(b"\x1e{\"a\":1} \x1e[1,");
    let halves = vec![
        (None, stream[..5000].to_vec()),
        (None, stream[5000..].to_vec()),
    ];
    let whole = vec![(None, stream)];
    for sources in [whole, halves] {
        for slurp in [false, true] {
            let run = walk_answers(&sources, slurp, true);
            assert_eq!(
                run,
                discards::bytewise_in(|| walk_answers(&sources, slurp, true))
            );
            assert_eq!(run.2.len(), 1, "the one complete record is a value");
        }
    }
}
