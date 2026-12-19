/// #6732: the first event a stream makes of several files is complete in the file that ends it,
/// the files that leave a container open do not, and a first event longer than the prefix a
/// read looks at is not judged (its failures are all reported, as before).
#[test]
fn first_event_completing_file_finds_the_file_that_ends_the_event_6732() {
    let files = |texts: &[&[u8]]| texts.iter().map(|t| t.to_vec()).collect::<Vec<_>>();
    assert_eq!(
        first_event_completing_file(&files(&[b"1", b"1\n"])),
        Some(1)
    );
    assert_eq!(
        first_event_completing_file(&files(&[b"1", b"", b"2"])),
        None
    );
    assert_eq!(
        first_event_completing_file(&files(&[b"[1", b",2]"])),
        Some(1)
    );
    assert_eq!(first_event_completing_file(&files(&[b"[", b"\"s\""])), None);
    assert_eq!(
        first_event_completing_file(&files(&[b"\xef\xbb\xbf", b"[1]\n"])),
        Some(1)
    );
    let long = vec![b'1'; crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT + 10];
    assert_eq!(first_event_completing_file(&[long, b"1\n".to_vec()]), None);
}

#[test]
fn the_joined_text_lag_agrees_with_the_single_file_lag_on_whole_values_6732() {
    // Two predicates answer "does this closer lag": `closing_event_lags` for one file that is a
    // whole value, `closer_lags_in_joined_text` for the stream the files make. On a whole value
    // they must agree, or a change to one desynchronises the two.
    for text in [
        "[1]",
        "{\"a\":\"b\"}",
        "[[],1]",
        "[1,2]",
        "[]",
        "[[1]]",
        "{\"a\":{}}",
        "[1]\n",
        "[\"]\"]",
        "{\"a\":\"x}\"}",
        "[1 ]",
        "[true]",
        "[null,\"a\\\"b\"]",
        "  [1]",
    ] {
        assert_eq!(
            closer_lags_in_joined_text(&[text.as_bytes().to_vec()]),
            closing_event_lags(text.as_bytes(), false),
            "{text:?}"
        );
    }
    // A closer that finishes a container another file opened lags with the joined text only.
    assert!(closer_lags_in_joined_text(&[
        b"[[".to_vec(),
        b"1]".to_vec()
    ]));
    assert!(closer_lags_in_joined_text(&[
        b"[[1".to_vec(),
        b"]".to_vec()
    ]));
    // A mismatched closer faults, and an unclosed text has no closer at its end.
    assert!(!closer_lags_in_joined_text(&[b"[1}".to_vec()]));
    assert!(!closer_lags_in_joined_text(&[b"[1".to_vec()]));
}

/// #6646: which `--seq` texts leave a closing event held back, each shape captured from jq
/// 1.7.1 (one failure reported where it lags, two where it does not).
#[test]
fn closing_event_lags_matches_jq_6646() {
    for (text, lags) in [
        ("[1]", true),
        ("[\"a\"]", true),
        ("[true]", true),
        ("[null]", true),
        ("[1 ]", true),
        ("[ 1]", true),
        ("  [1]", true),
        ("{\"a\":\"b\"}", true),
        ("[[],1]", true),
        ("[{},1]", true),
        ("[[1],2]", true),
        ("[-1.5e3]", true),
        ("[\"]\"]", true),
        ("[\"\\\"\"]", true),
        ("[]", false),
        ("{}", false),
        ("[[1]]", false),
        ("{\"a\":{}}", false),
        ("[1,[]]", false),
        ("[1,[2]]", false),
        ("{\"a\":1,\"b\":[]}", false),
        ("[[1],[2]]", false),
        ("[1]\n", false),
        ("[1]\t", false),
        ("1", false),
        ("", false),
        ("[1", false),
        ("[1,]", false),
        ("]", false),
    ] {
        let seq = format!("\u{1e}{text}");
        assert_eq!(closing_event_lags(seq.as_bytes(), true), lags, "{text:?}");
    }
    // Only a well-formed value lags: a mismatched closer or a key with no value is a fault.
    for text in ["[1}", "{\"a\":1]", "{\"a\"}", "[1][2]", "[1] [2]"] {
        let seq = format!("\u{1e}{text}");
        assert!(!closing_event_lags(seq.as_bytes(), true), "{text:?}");
    }
    // Only the last record counts.
    assert!(closing_event_lags(b"\x1e[[1]]\n\x1e[2]", true));
    assert!(!closing_event_lags(b"\x1e[1]\x1e{}", true));
}

use super::*;

/// #5713: `$ARGS` is built for a program that names it, wherever it stands, and only then.
#[test]
fn args_object_is_built_only_for_a_program_that_names_it_5713() {
    for named in [
        "$ARGS",
        "$ARGS.named.a",
        "[$ARGS.positional[]]",
        "1 | . + ($ARGS.named.a | length)",
        "def f: $ARGS; f",
        "def f($x): $x; f($ARGS)",
        "reduce range(2) as $i (0; . + ($ARGS.named.a | length))",
        "\"v=\\($ARGS.positional)\"",
        "try error($ARGS) catch .",
        ". as $ARGS | $ARGS",
        // A call a `def` shadows at another arity keeps its arguments in a fallback.
        "def limit(f): 1; [limit(1; $ARGS)]",
        "def range(f): 1; [range(0; $ARGS.positional | length)]",
        "def splits(f): 1; [splits(\"a\"; $ARGS.named.a)]",
    ] {
        let expr = jq::parse(named).unwrap_or_else(|e| panic!("{named:?}: {e:?}"));
        assert!(names_args_variable(&expr), "{named:?} names $ARGS");
    }
    for unnamed in [
        ".",
        "$a",
        "$a | length",
        "$ENV.PATH",
        ".ARGS",
        "\"$ARGS\"",
        "{ARGS: 1}",
        "def f($x): $x; f($a)",
        // Only a use counts: a binder nothing reads builds nothing.
        ". as $ARGS | 1",
    ] {
        let expr = jq::parse(unnamed).unwrap_or_else(|e| panic!("{unnamed:?}: {e:?}"));
        assert!(
            !names_args_variable(&expr),
            "{unnamed:?} does not name $ARGS"
        );
    }

    // The object itself is built for the one and not the other.
    let mut context = EvalContext::default();
    context
        .named
        .insert("a".to_string(), OwnedValue::String("x".into()));
    let used = jq::parse("$ARGS.named.a").unwrap();
    let unused = jq::parse("$a").unwrap();
    let built = args_var_if_named(&used, &context).expect("a program that reads $ARGS");
    assert!(built.to_json().contains("\"named\":{\"a\":\"x\"}"));
    assert!(args_var_if_named(&unused, &context).is_none());
}

/// #5674: a `--seq` stream is read as plain JSON only when nothing about it is unusual, and
/// is then the same text with each RS blanked (so every offset and line stays put); every
/// other stream comes back byte for byte, because stdin cannot be read twice.
#[test]
fn seq_stream_reads_as_plain_json_only_when_clean_5674() {
    let clean: &[&[u8]] = &[
        b"\x1e{\"a\":1}\n\x1e[2]\n",
        b"\x1e{\n \"a\": \"x y\"\n}\n\x1e3 \n",
        b"\x1e1\n\x1e\"a long string, with \\\"escapes\\\" in it\"\n",
        b"\n\x1e\n\x1e{}\n\n",
    ];
    for raw in clean {
        let got =
            seq_stream_as_plain_json(raw.to_vec(), false).unwrap_or_else(|_| panic!("{raw:?}"));
        let blanked: Vec<u8> = raw
            .iter()
            .map(|&b| if b == ASCII_RS { b' ' } else { b })
            .collect();
        assert_eq!(got, blanked, "{raw:?}");
    }
    let unusual: &[&[u8]] = &[
        b"",
        b"\x1e\x1e",
        b"{\"a\":1}\n",                  // no RS at all
        b"\xef\xbb\xbf\x1e{\"a\":1}\n",  // byte-order mark
        b"\x1e{\"a\":\"\xff\"}\n",       // not UTF-8
        b"\x1e{\"a\":1}\n\x1e{\"a\":\n", // truncated record: a warning
        b"\x1e{\"a\":1}@\n",             // junk after a value
        b"\x1e{\"a\":\"x\x1ey\"}\n",     // RS inside a string
        b"\x1e1\x1e2\n",                 // a number cut off by the next RS
        b"\x1e{\"a\":1} x\n",
    ];
    // `-s` adds a level to the deepest value, so a deep stream keeps the route that counts it.
    let deep = format!("\x1e{}{}\n", "[".repeat(100), "]".repeat(100)).into_bytes();
    assert!(seq_stream_as_plain_json(deep.clone(), false).is_ok());
    assert_eq!(seq_stream_as_plain_json(deep.clone(), true), Err(deep));
    for raw in unusual {
        assert_eq!(
            seq_stream_as_plain_json(raw.to_vec(), false),
            Err(raw.to_vec()),
            "{raw:?}"
        );
    }
}

/// #5661: which plain-JSON streams a program reading `input`/`inputs` converts as they are read. The
/// route is for a stream with nothing to report: an error, a BOM, a number only jq reads or a
/// document deep enough for its conversion to fail all keep the eager route, which places the
/// error where jq's reader meets it.
#[test]
fn lazy_json_spans_takes_only_clean_shallow_streams_5661() {
    let spans = |text: &str| lazy_json_spans(text);
    assert_eq!(spans("1\n22\n[3]\n"), Some(vec![(0, 1), (2, 4), (5, 8)]));
    assert_eq!(spans("  {\"a\":1} \"s\"\n\n"), Some(vec![(2, 9), (10, 13)]));
    assert_eq!(spans("1 2 3"), Some(vec![(0, 1), (2, 3), (4, 5)]));
    let deep_enough = format!("{}1{}\n", "[".repeat(64), "]".repeat(64));
    assert!(spans(&deep_enough).is_some());
    for refused in [
        "",
        " \n\t",
        "1\n2\n}\n",
        "{\"a\":\n",
        "\u{feff}1\n",
        "nan\n1\n",
        "007\n",
        "[1,]\n",
        "1\n\u{0}2\n",
    ] {
        assert_eq!(spans(refused), None, "{refused:?}");
    }
    let too_deep = format!("{}1{}\n", "[".repeat(65), "]".repeat(65));
    assert_eq!(spans(&too_deep), None);
    // Brackets inside a string do not count towards the depth.
    let in_string = format!("[\"{}\", 1]\n", "[".repeat(200));
    assert!(spans(&in_string).is_some());
}

/// #7264: the chunks of a lazy stream are 4 KiB, 8 KiB, ... up to 256 KiB, a window (512 KiB before
/// #7412), and stay there. The numbers are written out; the const assertions beside the constants
/// keep the first small.
#[test]
fn the_lazy_chunks_ramp_from_4_kib_to_256_kib_7264_7412() {
    let kib = |n: usize| n * 1024;
    let want = [4, 8, 16, 32, 64, 128, 256, 256, 256];
    for (index, &size) in want.iter().enumerate() {
        assert_eq!(lazy_chunk_budget(index), kib(size), "chunk {index}");
    }
    assert_eq!(lazy_chunk_budget(1000), kib(256));
    assert_eq!(LAZY_CHUNK_MAX_BYTES, lazy_window_bytes());
    assert_eq!(LAZY_BATCH_MAX_BYTES, lazy_window_bytes());
    // Which files try the lazy start (longer than this front) is what it was with a 64 KiB first
    // chunk; what the front's first chunk then decides is not (#7264).
    assert_eq!(LAZY_PREFIX_BYTES, kib(256));
    assert_eq!(LAZY_START_BYTES, kib(16));
}

/// #5853: a stream that turns malformed keeps the documents before its first fault lazy; a
/// number or literal last among them is the eager route's to decide, and a stream with
/// nothing before the fault, or a BOM, keeps none.
#[test]
fn lazy_json_scan_keeps_the_clean_start_of_a_malformed_stream_5853() {
    let scan = |text: &str| {
        let scan = lazy_json_scan(text);
        (scan.spans, scan.clean)
    };
    // A clean stream is the whole of it, as before.
    assert_eq!(scan("1\n[2]\n"), (vec![(0, 1), (2, 5)], true));
    // The documents before a fault, whatever the fault is.
    assert_eq!(scan("[1]\n[2]\n}\n"), (vec![(0, 3), (4, 7)], false));
    assert_eq!(scan("[1]\n[2]\nnan\n"), (vec![(0, 3), (4, 7)], false));
    assert_eq!(scan("[1]\n[2]\n007\n"), (vec![(0, 3), (4, 7)], false));
    assert_eq!(scan("[1]\n[2]\n[3,\n"), (vec![(0, 3), (4, 7)], false));
    assert_eq!(scan("[1]\n{\"a\" 2}\n"), (vec![(0, 3)], false));
    // A number or literal last before the fault goes to the eager route: `3}` is the error.
    assert_eq!(scan("1\n2\n3\n}\n"), (vec![(0, 1), (2, 3)], false));
    assert_eq!(scan("1 true\n}"), (vec![(0, 1)], false));
    assert_eq!(scan("\"a\" \"b\" }"), (vec![(0, 3), (4, 7)], false));
    // Nothing lazy to keep.
    assert_eq!(scan("}\n[1]\n"), (vec![], false));
    assert_eq!(scan("\u{feff}[1]\n[2]\n}"), (vec![], false));
    assert_eq!(scan("[1,\n"), (vec![], false));
    assert_eq!(scan("  \n"), (vec![], false));
    // A document too deep to convert lazily ends the lazy start there.
    let deep = format!("[1]\n{}1{}\n[2]\n", "[".repeat(65), "]".repeat(65));
    assert_eq!(scan(&deep), (vec![(0, 3)], false));
}

/// #5853: `get_inputs` hands the lazy start to the queue and reads only what follows it
/// eagerly: the documents after the fault, and the parse error with the count of documents
/// before it. The pin must be able to fail: it does, with the eager loop started at the front
/// of the text (every lazy document read twice), or with the bare-token back-off removed.
#[test]
fn get_inputs_reads_only_what_follows_the_lazy_start_eagerly_5853() {
    use clap::Parser;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("fault.json");
    std::fs::write(&path, "{\"a\":1}\n[2]\n}\n{\"a\":4}\n5\n").unwrap();
    let argv = ["jq", "-n", "inputs", path.to_str().unwrap()];
    let cmd = JqCommand::try_parse_from(argv).unwrap();
    let (mut open_failed, mut opened) = (false, Vec::new());
    let (inputs, locations, trailing, resumed) =
        get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
            .expect("no exit code")
            .expect("reads");
    let lazy = LAZY_JSON_INPUTS
        .with(|slot| slot.borrow_mut().take())
        .expect("the clean start is deferred");
    assert_eq!(lazy.len(), 1);
    assert_eq!(lazy[0].spans, vec![(0, 7), (8, 11)]);
    // The eager route holds the documents after the fault only, at their own lines.
    assert_eq!(
        inputs,
        vec![
            OwnedValue::object_from([("a".to_string(), OwnedValue::Int(4))]),
            OwnedValue::Int(5)
        ]
    );
    assert_eq!(locations.per_value().to_vec(), [(0, 4), (0, 5)]);
    assert!(trailing.is_none());
    // One parse error, after the lazy documents and before the first eager one.
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].0, 0);
    assert_eq!(resumed[0].1.line, 3);
    // The queue hands them out in that order.
    let tail = lazy_tail_items(inputs, &locations, trailing, resumed);
    let kinds: Vec<&str> = tail
        .map(|item| match item {
            jq::ProducedInput::Document(..) => "document",
            jq::ProducedInput::Error(..) => "error",
            jq::ProducedInput::End(..) => "end",
        })
        .collect();
    assert_eq!(kinds, ["error", "document", "document"]);
}

/// What a program reading `input` sees of `files` (written under `dir`, in order): the end
/// marker, then every document and parse error `input` pops, with the `(at ...)` location
/// after each, through and past the end (#4303); and how many documents the lazy route holds,
/// counting a source whose scan is still to come (#6455) as one.
/// `lazy_off` is the eager route, the reference the lazy one is held to (#5958).
fn observe_inputs(
    dir: &std::path::Path,
    files: &[&[u8]],
    lazy_off: bool,
    chunk: Option<usize>,
) -> (Vec<String>, usize) {
    observe_inputs_with(dir, files, &[], lazy_off, chunk)
}

/// [`observe_inputs`] with `flags` (`-R`) before the program.
///
/// Where the eager reader entered jq's reader model (ADR-0033 step 5: on a trigger), its answer
/// is held, through the first end of input, to the model's own read of the files from the start
/// of the stream: the entry at a sync point, carried there by `skip_plain`, and the splice of the
/// route's values before it change nothing the model answers. Whether that answer is jq's is the
/// reader model's own tests' and the reader oracle's to say.
pub(super) fn observe_inputs_with(
    dir: &std::path::Path,
    files: &[&[u8]],
    flags: &[&str],
    lazy_off: bool,
    chunk: Option<usize>,
) -> (Vec<String>, usize) {
    let entered = model_read::ENTERED.with(std::cell::Cell::get);
    let seen = observe_inputs_once(dir, files, flags, lazy_off, chunk);
    if lazy_off && model_read::ENTERED.with(std::cell::Cell::get) > entered {
        let on = &seen.0;
        let through_end = on
            .iter()
            .position(|row| row.starts_with("end "))
            .map_or(on.len(), |at| at + 1);
        assert_eq!(
            on[..through_end],
            model_read::transcript_alone(files)[..],
            "the route reads {files:?} as the model does from the start"
        );
    }
    seen
}

/// Run `read`, a lazy route's read of several files, and say whether the eager reader read a fault
/// of it: the rest of the stream handed over ([`hand_off_later_sources`]), or a fault in the last
/// file that jq's reader model declined.
fn noting_hand_off<T>(read: impl FnOnce() -> T) -> (T, bool) {
    let count =
        || HAND_OFFS.with(std::cell::Cell::get) + LAST_SOURCE_DECLINES.with(std::cell::Cell::get);
    let before = count();
    let seen = read();
    (seen, count() > before)
}

/// Hold a lazy route's transcript to the eager route's, row for row. Where the lazy route left
/// a fault to the eager reader ([`noting_hand_off`]), the line and column of a parse error
/// after the first are best effort (E1; limitations.md, a fault whose region needs the next
/// file's bytes, or that has no sync point), so those two numbers alone are not compared there:
/// every document, every message and every `(at ...)` location still is, and so is everything
/// through the first error.
#[track_caller]
fn assert_reads_as_eager(
    lazy: &[String],
    eager: &[String],
    handed_off: bool,
    context: std::fmt::Arguments<'_>,
) {
    if handed_off {
        assert_eq!(
            without_later_positions(lazy),
            without_later_positions(eager),
            "{context} (handed off)"
        );
    } else {
        assert_eq!(lazy, eager, "{context}");
    }
}

/// `rows` with `line N, column M` blanked in every parse error after the first.
fn without_later_positions(rows: &[String]) -> Vec<String> {
    let mut errors = 0;
    rows.iter()
        .map(|row| {
            if !row.starts_with("error ") {
                return row.clone();
            }
            errors += 1;
            if errors == 1 {
                return row.clone();
            }
            blank_position(row).unwrap_or_else(|| row.clone())
        })
        .collect()
}

/// `row` with the numbers of its `at line N, column M` replaced by `_`, if it has them.
fn blank_position(row: &str) -> Option<String> {
    let (message, rest) = row.rsplit_once(" at line ")?;
    let (line, rest) = rest.split_once(", column ")?;
    let (column, location) = rest.split_once(" at ")?;
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (number(line) && number(column)).then(|| format!("{message} at line _, column _ at {location}"))
}

/// The mask [`assert_reads_as_eager`] reads through blanks a later error's two numbers and
/// nothing else.
#[test]
fn only_a_later_errors_position_is_blanked_7987() {
    let rows: Vec<String> = [
        "doc a at Some((0, 1))",
        "error Unmatched '}' at line 2, column 1 at Some((0, 2))",
        "error Unmatched ']' at line 5, column 4 at Some((1, 2))",
        "error break at Some((1, 3))",
        "end at None",
    ]
    .map(str::to_owned)
    .to_vec();
    let mut expected = rows.clone();
    expected[2] = "error Unmatched ']' at line _, column _ at Some((1, 2))".to_owned();
    assert_eq!(without_later_positions(&rows), expected);
}

/// One read of [`observe_inputs_with`].
fn observe_inputs_once(
    dir: &std::path::Path,
    files: &[&[u8]],
    flags: &[&str],
    lazy_off: bool,
    chunk: Option<usize>,
) -> (Vec<String>, usize) {
    use clap::Parser;

    let mut argv = vec!["jq".to_string(), "-n".to_string()];
    argv.extend(flags.iter().map(|&flag| flag.to_owned()));
    argv.push("inputs".to_string());
    for (index, bytes) in files.iter().enumerate() {
        let path = dir.join(format!("stream{index}.json"));
        std::fs::write(&path, bytes).unwrap();
        argv.push(path.to_string_lossy().into_owned());
    }
    let cmd = JqCommand::try_parse_from(argv).unwrap();
    LAZY_ROUTE_OFF.with(|f| f.set(lazy_off));
    LAZY_CHUNK_BYTES.with(|c| c.set(chunk));
    let (mut open_failed, mut opened) = (false, Vec::new());
    let read = get_inputs(&cmd, true, true, &mut open_failed, &mut opened);
    LAZY_ROUTE_OFF.with(|f| f.set(false));
    let (inputs, locations, trailing, resumed) = read.expect("no exit code").expect("reads");
    let lazy_documents = LAZY_JSON_INPUTS.with(|slot| {
        slot.borrow().as_ref().map_or(0, |lazy| {
            lazy.iter()
                .map(|source| source.spans.len() + usize::from(source.more.is_some()))
                .sum()
        })
    }) + LAZY_RAW_INPUTS
        .with(|slot| slot.borrow().as_ref().map_or(0, Vec::len));
    seed_input_queue(false, inputs, &locations, trailing, resumed);
    // The end marker is read off the pops past the end (#4303): a scan that has not reached it
    // yet records a placeholder in `locations`.
    let mut seen = Vec::new();
    loop {
        let popped = match jq::pop_input() {
            jq::InputPop::Document(v) => format!("doc {v:?}"),
            jq::InputPop::ParseError(e) => format!("error {}", e.message),
            jq::InputPop::Exhausted => "end".to_string(),
        };
        seen.push(format!("{popped} at {:?}", jq::current_input_location()));
        if popped == "end"
            && seen
                .iter()
                .rev()
                .take_while(|s| s.starts_with("end"))
                .count()
                > 2
        {
            break;
        }
    }
    LAZY_CHUNK_BYTES.with(|c| c.set(None));
    (seen, lazy_documents)
}

/// What a `--seq` run holds for `files` (written under `dir`, in order) after [`get_inputs`]:
/// whether the records are left to be converted as the queue is read ([`LAZY_SEQ_INPUTS`]), how
/// many values were built up front, and everything the queue pops (every document and
/// parse error, with the `(at ...)` marker after each, through and past the end, #4303).
/// `lazy_off` is the eager route, the reference the lazy one is held to.
pub(super) fn observe_seq(
    dir: &std::path::Path,
    files: &[&[u8]],
    flags: &[&str],
    lazy_off: bool,
) -> (bool, usize, Vec<String>) {
    use clap::Parser;

    let mut argv = vec!["jq".to_string(), "--seq".to_string()];
    argv.extend(flags.iter().map(|&flag| flag.to_owned()));
    argv.push(if flags.contains(&"-n") { "inputs" } else { "." }.to_string());
    for (index, bytes) in files.iter().enumerate() {
        let path = dir.join(format!("seq{index}.json"));
        std::fs::write(&path, bytes).unwrap();
        argv.push(path.to_string_lossy().into_owned());
    }
    let cmd = JqCommand::try_parse_from(argv).unwrap();
    LAZY_ROUTE_OFF.with(|f| f.set(lazy_off));
    let (mut open_failed, mut opened) = (false, Vec::new());
    // The run's own reading: every non-slurped `--seq` run reads through the queue (#6147).
    let read = get_inputs(&cmd, true, true, &mut open_failed, &mut opened);
    LAZY_ROUTE_OFF.with(|f| f.set(false));
    let (inputs, locations, trailing, resumed) = read.expect("no exit code").expect("reads");
    let lazy = LAZY_SEQ_INPUTS.with(|slot| slot.borrow().is_some());
    let built = inputs.len();
    seed_input_queue(cmd.slurp, inputs, &locations, trailing, resumed);
    let mut seen = Vec::new();
    loop {
        let popped = match jq::pop_input() {
            jq::InputPop::Document(v) => format!("doc {v:?}"),
            jq::InputPop::ParseError(e) => format!("error {}", e.message),
            jq::InputPop::Exhausted => "end".to_string(),
        };
        seen.push(format!("{popped} at {:?}", jq::current_input_location()));
        if popped == "end"
            && seen
                .iter()
                .rev()
                .take_while(|s| s.starts_with("end"))
                .count()
                > 2
        {
            break;
        }
    }
    (lazy, built, seen)
}

/// #6500: a `--seq` stream read through the queue converts each record when the queue is read,
/// and the queue hands out what the eager route's does: every record, the reader's faults in
/// order with them, and the `(at ...)` marker after each, through and past the end. Every
/// stream of up to three pieces drawn from the shapes the walk tells apart (valid records,
/// faults of each wording, a byte that is not UTF-8, a record with no newline, a record cut at
/// the end), as `-n inputs` and as the plain run, over one file and over two with a record
/// across their boundary. The pin can fail: it does with the faults ordered after the records,
/// with a dropped record's place kept, and with the substitution of a byte that is not UTF-8
/// left out.
#[test]
fn a_seq_stream_converts_its_records_as_the_queue_is_read_6500() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pieces: [&[u8]; 9] = [
        b"\x1e{\"a\":1}\n",
        b"\x1e[1,\n",
        b"\x1e\"\xff\"\n",
        b"\x1e\"\xc3\"\n",
        b"\x1e12",
        b"\x1e}\n",
        b"\x1e1 2\n",
        b"xyz\n",
        b"\x1e\"cut",
    ];
    let mut streams: Vec<Vec<u8>> = Vec::new();
    for a in pieces {
        streams.push(a.to_vec());
        for b in pieces {
            streams.push([a, b].concat());
            for c in pieces {
                streams.push([a, b, c].concat());
            }
        }
    }
    let mut lazy_runs = 0;
    for stream in &streams {
        for flags in [&["-n"][..], &[][..]] {
            let (lazy, built, seen) = observe_seq(dir.path(), &[stream], flags, false);
            let (eager_lazy, _, eager_seen) = observe_seq(dir.path(), &[stream], flags, true);
            assert!(!eager_lazy, "the reference must be eager");
            assert_eq!(
                seen,
                eager_seen,
                "{flags:?} {:?}",
                String::from_utf8_lossy(stream)
            );
            assert!(!lazy || built == 0, "a lazy route builds no value up front");
            lazy_runs += usize::from(lazy);
        }
    }
    assert!(
        lazy_runs > streams.len(),
        "the lazy route must be the one tested"
    );
    // A record across the boundary of two files.
    let (lazy, _, seen) = observe_seq(dir.path(), &[b"\x1e{\"a\":", b"1}\n\x1e[1,\n"], &[], false);
    let (_, _, eager) = observe_seq(dir.path(), &[b"\x1e{\"a\":", b"1}\n\x1e[1,\n"], &[], true);
    assert!(lazy);
    assert_eq!(seen, eager);
    assert!(seen[0].starts_with("doc "), "{seen:?}");
}

/// #6500: what the lazy route leaves to the eager one: a slurp (one array of every record), and
/// a last file that did not open (its position is placed at the unopened file, #6480).
#[test]
fn a_seq_stream_the_lazy_route_cannot_place_is_read_eagerly_6500() {
    use clap::Parser;

    let dir = tempfile::tempdir().expect("tempdir");
    let (lazy, built, _) = observe_seq(dir.path(), &[b"\x1e1\n\x1e[1,\n"], &["-s"], false);
    assert!(!lazy && built == 1, "a slurp builds its array: {built}");
    let (lazy, _, _) = observe_seq(dir.path(), &[b"\x1e1\n\x1e[1,\n"], &[], false);
    assert!(lazy);
    // A last file that did not open.
    let file = dir.path().join("present.seq");
    std::fs::write(&file, b"\x1e1\n\x1e[1,\n").unwrap();
    let missing = dir.path().join("missing.seq");
    let cmd = JqCommand::try_parse_from([
        "jq".to_string(),
        "--seq".to_string(),
        ".".to_string(),
        file.to_string_lossy().into_owned(),
        missing.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let (mut open_failed, mut opened) = (false, Vec::new());
    let read = get_inputs(&cmd, false, true, &mut open_failed, &mut opened);
    let (inputs, ..) = read.expect("no exit code").expect("reads");
    assert!(LAZY_SEQ_INPUTS.with(|slot| slot.borrow().is_none()));
    assert_eq!(inputs.len(), 1);
}

/// #6451: a lone source started on the front of it reads as one read whole: every document and
/// error `input` pops and the `(at ...)` marker after each, through and past the end, for clean
/// streams with a fault, a byte that is not UTF-8 or a character cut by the front's end at every
/// position, and every front length up to the stream's. The pin must be able to fail: it does
/// with the rest left unread, with a front accepted that holds no newline after its chunk, and
/// with a substitution's end of stream read off its text and not the bytes as read (the long
/// last line, which jq's 4095-byte reads split where the text is shorter).
#[test]
fn a_lone_source_started_on_its_front_reads_as_one_read_whole_6451() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |bytes: &[u8], front: Option<usize>| {
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(front));
        let seen = observe_inputs(dir.path(), &[bytes], false, Some(8));
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(None));
        seen.0
    };
    let clean: &[u8] = b"{\"a\":\"\xc3\xa9\"} [1,2]\n\"\xe2\x82\xac\" 3\n{\"b\":[]} true\n";
    let inserts: [&[u8]; 6] = [
        b"}",
        b"\xff",
        b"\"\xc3(\" ",
        b"\xef\xbb\xbf",
        b"007 ",
        b"\"x",
    ];
    let mut streams: Vec<Vec<u8>> = vec![clean.to_vec(), [b"\xef\xbb\xbf", clean].concat()];
    for insert in inserts {
        for at in 0..=clean.len() {
            streams.push([&clean[..at], insert, &clean[at..]].concat());
        }
    }
    // Ten bytes that are not UTF-8 in a last line of 4095 without a newline: the substitution
    // makes them one U+FFFD, so the text's last line ends inside a read and the bytes' fills it.
    let long_last_line = [clean, b"\"", &[0xff; 10], &[b'a'; 4083], b"\""].concat();
    let whole = observe(&long_last_line, None);
    for front in 1..20 {
        assert_eq!(
            observe(&long_last_line, Some(front)),
            whole,
            "front {front}"
        );
    }
    let started = LONE_FRONT_STARTS.with(std::cell::Cell::get);
    for stream in &streams {
        let whole = observe(stream, None);
        for front in 1..stream.len() {
            assert_eq!(
                observe(stream, Some(front)),
                whole,
                "front {front} of {:?}",
                String::from_utf8_lossy(stream)
            );
        }
    }
    // The route was taken, and not only by the clean streams.
    let started = LONE_FRONT_STARTS.with(std::cell::Cell::get) - started;
    assert!(
        started > 4 * streams.len(),
        "{started} runs started on a front"
    );
}

/// #7023: a lone source read a window at a time hands out what one read whole does: every
/// document and error `input` pops and the `(at ...)` marker after each, through and past the end,
/// for streams with a fault, a byte that is not UTF-8, a document across lines or a character cut
/// at every position, over every front and window length. The pin can fail: it does with the
/// counter not moved with the text that is dropped, with the dropped lines not counted in the end
/// of the stream, and with a scan that stopped at a window's end taken for the stream's.
#[test]
fn a_lone_source_read_in_windows_reads_as_one_read_whole_7023() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |bytes: &[u8], front: Option<usize>, window: Option<usize>| {
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(front));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(window));
        let seen = observe_inputs(dir.path(), &[bytes], false, Some(8));
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(None));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        seen.0
    };
    let clean: &[u8] =
        b"{\"a\":\"\xc3\xa9\"} [1,\n2]\n\"\xe2\x82\xac\" 3\n{\"b\":\n[]} true\n\n\n7\n[\"x\"]\n";
    let inserts: [&[u8]; 6] = [
        b"}",
        b"\xff",
        b"\"\xc3(\" ",
        b"\xef\xbb\xbf",
        b"007 ",
        b"\"x",
    ];
    let mut streams: Vec<Vec<u8>> = vec![clean.to_vec(), clean[..clean.len() - 1].to_vec()];
    for insert in inserts {
        for at in 0..=clean.len() {
            streams.push([&clean[..at], insert, &clean[at..]].concat());
        }
    }
    let slid = LAZY_WINDOWS_READ.with(std::cell::Cell::get);
    for stream in &streams {
        let whole = observe(stream, None, None);
        for front in [1, 6, 13, 21] {
            if front >= stream.len() {
                continue;
            }
            for window in [1, 4, 9, 40] {
                assert_eq!(
                    observe(stream, Some(front), Some(window)),
                    whole,
                    "front {front} window {window} of {:?}",
                    String::from_utf8_lossy(stream)
                );
            }
        }
    }
    let (windows, dropped) = LAZY_WINDOWS_READ.with(std::cell::Cell::get);
    assert!(
        windows > slid.0 + streams.len() && dropped > slid.1,
        "the windows were read and the text before them dropped: {windows} {dropped}"
    );
}

/// #7987 step 7b: with the reader model on, the lazy routes (a lone source started on its front and
/// read a window at a time, and several files each read a window at a time) read every fault through
/// the model and hand back to the scan after it, so what `input` pops, with the `(at ...)` marker after
/// each, through the first end of input, is the model's own read of the files from the stream's start
/// ([`model_read::transcript_alone`]): past every fault, not only through the first, and over the
/// bytes as read where a byte is not UTF-8. Every region is entered from a sync point the producer's
/// counters give or the last hand-back carried, and every fault here is one the model was entered for.
/// The pin can fail: it does with the line breaks a fault dropped counted in the next region's entry
/// (the carried lag), with the hand-back's state not carried to a second fault on the same line, and
/// with the end of input after a fault at EOF read off the text.
#[test]
fn the_lazy_routes_read_past_their_faults_as_the_model_reads_the_files_7987() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |files: &[&[u8]], front: Option<usize>, window: usize| {
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(front));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(window)));
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(1)));
        let seen = observe_inputs_once(dir.path(), files, &[], false, Some(8)).0;
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(None));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        let through_end = seen
            .iter()
            .position(|row| row.starts_with("end "))
            .map_or(seen.len(), |at| at + 1);
        seen[..through_end].to_vec()
    };
    let clean: &[u8] =
        b"{\"a\":\"\xc3\xa9\"} [1,\n2]\n\"x\" 3\n{\"b\":\n[]} true\n\n\n7\n[\"x\"]\n";
    let inserts: [&[u8]; 7] = [
        b"}",
        b"6 } 7",
        b"} }\n}",
        b"\"\xc3(\" }",
        b"\xff",
        b"[1 2]",
        b"\"x",
    ];
    // The line starts of `clean` that no value holds: each stream has a fault there, and a second
    // one later on, and its three files are cut there.
    let (values, _) = split_json_values(clean);
    let starts: Vec<usize> = (0..=clean.len())
        .filter(|&at| at == 0 || clean[at - 1] == b'\n')
        .filter(|&at| !values.iter().any(|&(start, end)| start < at && at < end))
        .collect();
    let mut streams: Vec<(Vec<u8>, usize)> = Vec::new();
    for insert in inserts {
        for &at in &starts {
            let stream = [&clean[..at], insert, b"\n", clean, b"}\n", clean].concat();
            streams.push((stream, at));
        }
    }
    let regions = LAZY_MODEL_REGIONS.with(std::cell::Cell::get);
    let hand_offs = HAND_OFFS.with(std::cell::Cell::get);
    for (stream, cut) in &streams {
        let model = model_read::transcript_alone(&[stream]);
        for (front, window) in [(Some(6), 1), (Some(13), 9), (Some(21), 40), (None, 4)] {
            assert_eq!(
                observe(&[stream], front, window),
                model,
                "front {front:?} window {window} of {:?}",
                String::from_utf8_lossy(stream)
            );
        }
        // Several files, cut where a line starts between values, so no value runs on across a
        // seam (a fault in a value cut across files is read by the eager reader).
        let files: [&[u8]; 3] = [&stream[..*cut], clean, &stream[*cut..]];
        assert_eq!(
            observe(&files, None, 9),
            model_read::transcript_alone(&files),
            "three files of {:?}",
            String::from_utf8_lossy(stream)
        );
    }
    let regions = LAZY_MODEL_REGIONS.with(std::cell::Cell::get) - regions;
    assert!(
        regions > 4 * streams.len(),
        "{regions} regions over {} streams",
        streams.len()
    );
    assert_eq!(
        HAND_OFFS.with(std::cell::Cell::get),
        hand_offs,
        "no fault was handed to the eager reader"
    );
}

/// #7987 step 7b: a fault drops the rest of the read jq's parser was in, and the parser's column
/// does not count those bytes. Where that read ran to the end of a file, the parser's line runs on
/// into the next file: the next file's column starts where the parser stood, short of the stream's
/// by the bytes dropped, and past it where the read ended on a line break that was dropped too (the
/// parser did not count that line break either, so its column did not go back to 0). A file in
/// between moves both columns on alike, and its line break, which the parser reads, settles the
/// column again. Each set of files is read by the lazy route with every region in the model and
/// held to jq 1.7.1's messages, captured from `/usr/bin/jq -n '[limit(7; range(100) as $i | (try
/// input catch .))]' FILES`, and to the model's read of the files from the stream's start. The pin
/// fails with the next file entered at the stream's column (`column 15` and `column 17` for the
/// first set, jq's `12` and `14`).
#[test]
fn a_line_a_fault_dropped_the_rest_of_runs_on_into_the_next_file_7987() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |files: &[&[u8]], window: Option<usize>| {
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(window));
        let seen = observe_inputs_once(dir.path(), files, &[], false, Some(8)).0;
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        seen
    };
    let errors = |rows: &[String]| -> Vec<String> {
        rows.iter()
            .filter_map(|row| row.strip_prefix("error "))
            .map(|row| row[..row.rfind(" at Some(").unwrap_or(row.len())].to_owned())
            .collect()
    };
    // The line the first file ends on, with and without its line break; what follows it.
    let cut: &[u8] = b"{\"a\":\"\xc3\xa9\"}} [1";
    let cut_line: &[u8] = b"{\"a\":\"\xc3\xa9\"}} [1,\n";
    let after: &[u8] = b",\n2]\n\"x\" 3\n";
    let after_line: &[u8] = b"2]\n\"x\" 3\n";
    let sets: [(&[&[u8]], [&str; 3]); 7] = [
        (
            &[cut, after],
            [
                "Unmatched '}' at line 1, column 11",
                "Expected value before ',' at line 1, column 12",
                "Unmatched ']' at line 1, column 14",
            ],
        ),
        (
            &[cut, b" ", after],
            [
                "Unmatched '}' at line 1, column 11",
                "Expected value before ',' at line 1, column 13",
                "Unmatched ']' at line 1, column 15",
            ],
        ),
        (
            &[cut, b"", after],
            [
                "Unmatched '}' at line 1, column 11",
                "Expected value before ',' at line 1, column 12",
                "Unmatched ']' at line 1, column 14",
            ],
        ),
        (
            &[cut, b" ", b"", b" ", after],
            [
                "Unmatched '}' at line 1, column 11",
                "Expected value before ',' at line 1, column 14",
                "Unmatched ']' at line 1, column 16",
            ],
        ),
        (
            &[cut, b"\n", after],
            [
                "Unmatched '}' at line 1, column 11",
                "Expected value before ',' at line 2, column 1",
                "Unmatched ']' at line 2, column 3",
            ],
        ),
        (
            &[cut_line, after_line],
            [
                "Unmatched '}' at line 1, column 11",
                "Unmatched ']' at line 1, column 13",
                "",
            ],
        ),
        (
            &[cut_line, b" ", after_line],
            [
                "Unmatched '}' at line 1, column 11",
                "Unmatched ']' at line 1, column 14",
                "",
            ],
        ),
    ];
    for (files, jq) in sets {
        let jq: Vec<&str> = jq.into_iter().filter(|error| !error.is_empty()).collect();
        let model = model_read::transcript_alone(files);
        for window in [None, Some(1), Some(9), Some(40)] {
            let seen = observe(files, window);
            let context = format!(
                "window {window:?} of {:?}",
                files
                    .iter()
                    .map(|file| String::from_utf8_lossy(file))
                    .collect::<Vec<_>>()
            );
            assert_eq!(errors(&seen), jq, "{context}");
            let through_end = seen
                .iter()
                .position(|row| row.starts_with("end "))
                .map_or(seen.len(), |at| at + 1);
            assert_eq!(seen[..through_end], model[..], "{context}");
        }
    }
}

/// #7023: the text a lone source holds is a window past the documents handed out, not the file.
#[test]
fn a_lone_source_read_in_windows_holds_a_window_of_text_7023() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut stream = Vec::new();
    for n in 0..30_000 {
        stream.extend_from_slice(
            format!("{{\"n\":{n},\"pad\":\"xxxxxxxxxxxxxxxxxxxxxxxx\"}}\n").as_bytes(),
        );
    }
    let whole = {
        LAZY_ROUTE_OFF.with(|f| f.set(true));
        let seen = observe_inputs(dir.path(), &[&stream], true, None).0;
        LAZY_ROUTE_OFF.with(|f| f.set(false));
        seen
    };
    LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
    LAZY_TEXT_PEAK.with(|n| n.set(0));
    let windowed = observe_inputs(dir.path(), &[&stream], false, None).0;
    LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
    let peak = LAZY_TEXT_PEAK.with(std::cell::Cell::get);
    assert_eq!(windowed, whole);
    assert!(
        peak < stream.len() / 3,
        "the text held peaked at {peak} of {} bytes",
        stream.len()
    );
}

/// #7447: a lone source whose first document is longer than the front is still started on its
/// front: the start reads on, twice as far each time, until the document ends, and the rest is read
/// in windows, so the text held is the document and a window, not the file. It hands out what the
/// source read whole does, for a first document that is a string, an array across one line or an
/// object across many, and for one with a fault inside it, which reads the source whole as before.
/// The pin fails with the start turned down at the front's end, as it was.
#[test]
fn a_first_document_longer_than_the_front_still_starts_on_it_7447() {
    let dir = tempfile::tempdir().expect("tempdir");
    let firsts = [
        format!("\"{}\"", "a".repeat(300_000)),
        format!(
            "[{}]",
            (0..60_000)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
        format!(
            "{{\n{}\n}}",
            (0..12_000)
                .map(|n| format!("  \"k{n}\": [{n}, \"v{n}\"]"))
                .collect::<Vec<_>>()
                .join(",\n")
        ),
    ];
    let mut rest = Vec::new();
    for n in 0..60_000 {
        rest.extend_from_slice(
            format!("{{\"n\":{n},\"pad\":\"xxxxxxxxxxxxxxxxxxxxxxxx\"}}\n").as_bytes(),
        );
    }
    for first in &firsts {
        assert!(first.len() > LAZY_PREFIX_BYTES, "{}", first.len());
        let stream = [first.as_bytes(), b"\n", &rest].concat();
        let whole = observe_inputs(dir.path(), &[&stream], true, None).0;
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
        LAZY_TEXT_PEAK.with(|n| n.set(0));
        let starts = LONE_FRONT_STARTS.with(std::cell::Cell::get);
        let windowed = observe_inputs(dir.path(), &[&stream], false, None).0;
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        let peak = LAZY_TEXT_PEAK.with(std::cell::Cell::get);
        assert_eq!(windowed, whole);
        assert_eq!(
            LONE_FRONT_STARTS.with(std::cell::Cell::get),
            starts + 1,
            "started on the front"
        );
        assert!(
            peak < first.len() * 2 + (256 << 10),
            "the text held peaked at {peak} of {} bytes, the first document {}",
            stream.len(),
            first.len()
        );
        // A fault inside the first document: the source is read whole, as before.
        let broken = [&first.as_bytes()[..first.len() - 1], b" x\n", &rest].concat();
        let whole = observe_inputs(dir.path(), &[&broken], true, None).0;
        let starts = LONE_FRONT_STARTS.with(std::cell::Cell::get);
        assert_eq!(observe_inputs(dir.path(), &[&broken], false, None).0, whole);
        assert_eq!(LONE_FRONT_STARTS.with(std::cell::Cell::get), starts);
    }
}

/// #7447: the first of several files whose first document is longer than the front is read on
/// for by the gate ([`first_document_file_is_lazy`]), so the files are read a window at a time
/// and not all whole; they hand out what the files read whole do. A first document with a fault
/// inside it still turns the gate down. The pin fails with the gate's old give-up at the front.
#[test]
fn several_files_with_a_long_first_document_are_read_in_windows_7447() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rest: Vec<u8> = (0..4_000)
        .flat_map(|n| format!("{{\"n\":{n},\"pad\":\"xxxxxxxxxxxxxxxxxxxxxx\"}}\n").into_bytes())
        .collect();
    let long = format!(
        "[{}]\n",
        (0..60_000)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(long.len() > LAZY_PREFIX_BYTES);
    let first = [long.as_bytes(), &rest].concat();
    let broken = [&long.as_bytes()[..long.len() - 2], b" x\n", &rest].concat();
    for (files, windowed) in [([&first, &rest], true), ([&broken, &rest], false)] {
        let files: [&[u8]; 2] = [files[0], files[1]];
        let whole = observe_inputs(dir.path(), &files, true, None).0;
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
        let started = SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get);
        LAZY_TEXT_PEAK.with(|n| n.set(0));
        let seen = observe_inputs(dir.path(), &files, false, None).0;
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        assert_eq!(seen, whole);
        assert_eq!(
            SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get) - started,
            usize::from(windowed),
            "windowed {windowed}"
        );
        if windowed {
            let peak = LAZY_TEXT_PEAK.with(std::cell::Cell::get);
            assert!(peak < long.len() * 2 + (256 << 10), "peak {peak}");
        }
    }
}

/// #7024: several files read a window at a time, each a lazy source of its own, hand out what the
/// files read whole do: every document and error `input` pops and the `(at ...)` marker after each,
/// through and past the end. The streams are cut into two and three files at every other byte, with a
/// fault, a document a file starts and the next ends, a number one file ends and the next goes on
/// with, a BOM, a document too deep for jq's parser (whose message names where its file starts), a
/// blank and an empty file (white space longer than a window too), over two window lengths. A run
/// the gate turns down (a first file the whole route stitches) is compared all the same. The pin can
/// fail: it does with the next
/// file's start counted over the window held and not the file, with a later file's text not read
/// for the eager reader a fault hands the stream to, and with the consumed text left in for its
/// stitch.
#[test]
fn several_files_read_in_windows_read_as_read_whole_7024() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |files: &[&[u8]], windowed: bool, window: Option<usize>| {
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(window));
        let seen = observe_inputs(dir.path(), files, !windowed, Some(8));
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        seen.0
    };
    let deep = format!("{}{}\n", "[".repeat(257), "]".repeat(257));
    let clean: &[u8] =
        b"{\"a\":\"\xc3\xa9\"} [1,\n2]\n\"\xe2\x82\xac\" 3\n{\"b\":\n[]} true\n\n\n7\n[\"x\"]\n";
    let inserts: [&[u8]; 6] = [
        b"}",
        b"\xef\xbb\xbf",
        b"007 ",
        b"\"x",
        b"12",
        deep.as_bytes(),
    ];
    let mut streams: Vec<Vec<u8>> = vec![
        clean.to_vec(),
        clean[..clean.len() - 1].to_vec(),
        [b"\xef\xbb\xbf", clean].concat(),
    ];
    for insert in inserts {
        for at in (0..=clean.len()).step_by(3) {
            streams.push([&clean[..at], insert, &clean[at..]].concat());
        }
    }
    let started = SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get);
    let mut runs = 0;
    let mut check = |files: &[&[u8]]| {
        let whole = observe(files, false, None);
        for window in [1, 40] {
            let (seen, handed_off) = noting_hand_off(|| observe(files, true, Some(window)));
            assert_reads_as_eager(
                &seen,
                &whole,
                handed_off,
                format_args!(
                    "window {window} of {:?}",
                    files
                        .iter()
                        .map(|file| String::from_utf8_lossy(file))
                        .collect::<Vec<_>>()
                ),
            );
        }
        // A cut through a character leaves files that are not UTF-8 on their own, which the gate
        // turns down as the route that reads them whole does, and so is a first file with a document
        // that route stitches onto the next, and a stream of white space alone.
        if files.iter().all(|file| std::str::from_utf8(file).is_ok()) {
            let mut texts: Vec<(Option<usize>, String)> = files
                .iter()
                .enumerate()
                .map(|(at, file)| (Some(at), String::from_utf8(file.to_vec()).unwrap()))
                .collect();
            if let Some((_, text)) = texts.iter_mut().find(|(_, text)| !text.is_empty()) {
                let bom = crate::cli::front_matter::leading_bom_len(text.as_bytes());
                text.drain(..bom);
            }
            // The chunk size `observe` scans with.
            LAZY_CHUNK_BYTES.with(|c| c.set(Some(8)));
            let lazy = matches!(lazy_json_sources(&texts, None), SeveralStart::Lazy(..));
            LAZY_CHUNK_BYTES.with(|c| c.set(None));
            if lazy {
                runs += 2;
            }
        }
    };
    for stream in &streams {
        // Every other byte of the short streams; the deep document's 514 are cut every few.
        for cut in (0..=stream.len()).step_by((stream.len() / 40).max(2)) {
            check(&[&stream[..cut], &stream[cut..]]);
        }
        let (third, half) = (stream.len() / 3, stream.len() / 2);
        check(&[&stream[..third], &stream[third..half], &stream[half..]]);
        // A blank and an empty file between, and an empty and a blank one last.
        check(&[&stream[..half], b" \n\n", b"", &stream[half..]]);
        check(&[&stream[..half], &stream[half..], b"", b"\n"]);
        // A blank and an empty file first, and white space longer than a window at a file's front.
        check(&[b"\n \n", b"", &stream[..half], &stream[half..]]);
        check(&[
            &stream[..half],
            &[b" \n".repeat(30).as_slice(), &stream[half..]].concat(),
        ]);
    }
    // Files of white space alone.
    check(&[b"", b" \n\n"]);
    check(&[b"\n", b"", b"\t\r\n"]);
    let started = SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get) - started;
    assert_eq!(
        started, runs,
        "every windowed run the gate admits took the route"
    );
    assert!(runs > 4_000, "{runs} runs");
}

/// #7024: the text several files read a window at a time hold is a window past the documents
/// handed out, not a file.
#[test]
fn several_files_read_in_windows_hold_a_window_of_text_7024() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = |tag: &str| -> Vec<u8> {
        (0..20_000)
            .flat_map(|n| {
                format!("{{\"{tag}\":{n},\"pad\":\"xxxxxxxxxxxxxxxxxxxxxx\"}}\n").into_bytes()
            })
            .collect()
    };
    let (a, b, c) = (file("a"), file("b"), file("c"));
    let files: [&[u8]; 3] = [&a, &b, &c];
    let whole = observe_inputs(dir.path(), &files, true, None).0;
    LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
    LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
    LAZY_TEXT_PEAK.with(|n| n.set(0));
    let windowed = observe_inputs(dir.path(), &files, false, None).0;
    LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
    LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
    let peak = LAZY_TEXT_PEAK.with(std::cell::Cell::get);
    assert_eq!(windowed, whole);
    assert!(
        peak < a.len() / 3,
        "the text held peaked at {peak} of a file's {} bytes",
        a.len()
    );
}

/// #7024: a blank or empty file, and white space longer than a window at a file's front, are read past
/// and hand nothing to the eager reader: the route that reads the files whole skips a blank file, and
/// a hand-off reads the rest of the stream whole. A file of documents after them is still read in
/// windows.
#[test]
fn blank_files_hand_nothing_to_the_eager_reader_7024() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docs: Vec<u8> = (0..20_000)
        .flat_map(|n| format!("{{\"n\":{n},\"pad\":\"xxxxxxxxxxxxxxxxxxxxxx\"}}\n").into_bytes())
        .collect();
    let spaces = [b"\n".repeat(200_000), docs.clone()].concat();
    let shapes: [Vec<&[u8]>; 4] = [
        vec![b"", &docs, &docs],
        vec![b" \n\n", &docs, &docs],
        vec![&docs, b"", b"\n", &docs],
        vec![&docs, &spaces],
    ];
    for files in shapes {
        let whole = observe_inputs(dir.path(), &files, true, None).0;
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
        let (handed, started) = (
            HAND_OFFS.with(std::cell::Cell::get),
            SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get),
        );
        LAZY_TEXT_PEAK.with(|n| n.set(0));
        let windowed = observe_inputs(dir.path(), &files, false, None).0;
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
        let peak = LAZY_TEXT_PEAK.with(std::cell::Cell::get);
        assert_eq!(windowed, whole);
        assert_eq!(
            SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get),
            started + 1
        );
        assert_eq!(HAND_OFFS.with(std::cell::Cell::get), handed, "a hand-off");
        // White space is held until a document follows it; documents are read in windows.
        assert!(peak < docs.len() / 2 + 200_000, "peak {peak}");
    }
}

/// #7480: a document a file ends inside (a container, a string, a number one file ends and the next
/// goes on with, a file that is all inside one) is carried onto the front of the next file, and the
/// run reads on lazily: nothing is handed to the eager reader, which turned every later document into
/// a value up front, and several files read in windows hold a window, not a file. Files read whole
/// (shorter than the windowed route's least) carry it on as well. Each run hands out what the eager
/// route does. A fault in the cut document still hands the stream over, from the next file. The pin
/// fails with the hand-off at every such cut.
#[test]
fn a_document_cut_across_files_is_carried_on_lazily_7480() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docs: Vec<u8> = (0..20_000)
        .flat_map(|n| {
            if n % 9 == 4 {
                format!("{n}\n").into_bytes()
            } else {
                format!("{{\"n\":{n},\n\"pad\":\"xxxxxxxxxxxxxxxxxxxxxx\"}}\n").into_bytes()
            }
        })
        .collect();
    assert!(docs.len() > 10 * (64 << 10), "{} bytes", docs.len());
    let third = docs.len() / 3;
    // A number the first file ends inside, and the byte after an object's opener.
    let number = docs.windows(6).position(|w| w == b"\n6664\n").unwrap() + 3;
    let opener = third + docs[third..].iter().position(|&b| b == b'{').unwrap() + 1;
    let cut = |at: &[usize]| -> Vec<&[u8]> {
        let mut pieces = Vec::new();
        let mut prev = 0;
        for &at in at {
            pieces.push(&docs[prev..at]);
            prev = at;
        }
        pieces.push(&docs[prev..]);
        pieces
    };
    let shapes: Vec<Vec<&[u8]>> = vec![
        cut(&[third + 7, 2 * third + 13]),
        cut(&[third + 1, third + 4, third + 9]),
        cut(&[number, 2 * third]),
        cut(&[third + 20, third + 20, 2 * third]),
        {
            let mut files = cut(&[opener]);
            files.insert(1, b"\n \n");
            files
        },
    ];
    for files in &shapes {
        let whole = observe_inputs(dir.path(), files, true, None).0;
        for windowed in [true, false] {
            if windowed {
                LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
                LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
            }
            let (handed, started) = (
                HAND_OFFS.with(std::cell::Cell::get),
                SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get),
            );
            LAZY_TEXT_PEAK.with(|n| n.set(0));
            let seen = observe_inputs(dir.path(), files, false, None).0;
            LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
            LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
            assert_eq!(seen, whole, "windowed {windowed}");
            assert_eq!(
                SEVERAL_WINDOWED_STARTS.with(std::cell::Cell::get),
                started + usize::from(windowed)
            );
            assert_eq!(
                HAND_OFFS.with(std::cell::Cell::get),
                handed,
                "a hand-off, windowed {windowed}"
            );
            if windowed {
                let peak = LAZY_TEXT_PEAK.with(std::cell::Cell::get);
                // A few 64 KiB windows, where a hand-off held every file after the cut.
                assert!(peak < 5 * (64 << 10), "peak {peak}");
            }
        }
    }
    // A fault in the cut document, met in the next file: that file hands the rest over.
    let at = opener - 1;
    let broken = [&docs[..at], b"{\"n\":}", &docs[at..]].concat();
    let files: [&[u8]; 3] = [
        &broken[..at + 4],
        &broken[at + 4..2 * third],
        &broken[2 * third..],
    ];
    let whole = observe_inputs(dir.path(), &files, true, None).0;
    LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
    LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(64 << 10)));
    let handed = HAND_OFFS.with(std::cell::Cell::get);
    let seen = observe_inputs(dir.path(), &files, false, None).0;
    LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
    LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
    assert_reads_as_eager(
        &seen,
        &whole,
        true,
        format_args!("a fault in the cut document"),
    );
    assert_eq!(HAND_OFFS.with(std::cell::Cell::get), handed + 1);
    assert!(
        seen.iter().any(|item| item.starts_with("error")),
        "{seen:?}"
    );
}

/// #7024: a first file with a document that the route reading the files whole stitches onto the next
/// before it takes them lazily (its first chunk ends in a fault, a document it does not finish, or a
/// number or literal the next file may go on with) is left to that route, which then stays lazy:
/// the windowed route would hand the rest of the stream to the eager reader at its end. The gate and
/// [`lazy_json_sources`] agree on every shape, and a long first file is taken on its front.
#[test]
fn a_first_file_the_whole_route_stitches_is_left_to_it_7024() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let later = dir.path().join("later.json");
    std::fs::write(&later, b"{\"b\":2}\n").unwrap();
    let firsts: [&[u8]; 9] = [
        b"{\"a\":1}\n",
        b"{\"a\":1}\n42",
        b"{\"a\":1}\n42\n",
        b"{\"a\":1}\n{\"split\":",
        b"{\"a\":1}\n}",
        b"true",
        b"\"s\"",
        b"[1,2]",
        b"\xef\xbb\xbf{\"a\":1}\n",
    ];
    for first in firsts {
        let path = dir.path().join("first.json");
        std::fs::write(&path, first).unwrap();
        let cmd = JqCommand::try_parse_from([
            "jq",
            "-n",
            "inputs",
            &path.to_string_lossy(),
            &later.to_string_lossy(),
        ])
        .unwrap();
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
        let taken = several_lazy_windowed_files(&cmd, true, &get_input_files(&cmd)).is_some();
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        let bom = crate::cli::front_matter::leading_bom_len(first);
        let text = String::from_utf8(first[bom..].to_vec()).unwrap();
        let whole = matches!(
            lazy_json_sources(&[(Some(0), text), (Some(1), "{\"b\":2}\n".into())], None),
            SeveralStart::Lazy(..)
        );
        assert_eq!(taken, whole, "{:?}", String::from_utf8_lossy(first));
    }
    // A first file longer than the front is taken when its front's first chunk is clean with more
    // after it, and not when it starts with a fault.
    let long: Vec<u8> = (0..30_000)
        .flat_map(|n| format!("{{\"n\":{n}}}\n").into_bytes())
        .collect();
    for (first, taken) in [
        (long.clone(), true),
        ([b"}".as_slice(), &long].concat(), false),
    ] {
        let path = dir.path().join("first.json");
        std::fs::write(&path, &first).unwrap();
        let cmd = JqCommand::try_parse_from([
            "jq",
            "-n",
            "inputs",
            &path.to_string_lossy(),
            &later.to_string_lossy(),
        ])
        .unwrap();
        assert!(first.len() > lazy_prefix_bytes());
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
        let got = several_lazy_windowed_files(&cmd, true, &get_input_files(&cmd)).is_some();
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        assert_eq!(got, taken);
    }
}

/// #7024: the gate takes 2 to [`MAX_WINDOWED_FILES`] regular files of UTF-8 under a program that reads
/// `input`, 4 MiB between them, and leaves every other run to the route that reads them whole.
#[test]
fn several_lazy_windowed_files_take_only_regular_utf8_files_7024() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let a = write("a.json", b"{\"a\":1}\n");
    let b = write("b.json", b"[\"\xc3\xa9\"]\n");
    let bad = write("bad.json", b"\"\xff\"\n");
    let cmd = |flags: &[&str], files: &[&PathBuf]| {
        let mut argv = vec!["jq".to_string()];
        argv.extend(flags.iter().map(|&flag| flag.to_owned()));
        argv.push("inputs".to_string());
        argv.extend(files.iter().map(|path| path.to_string_lossy().into_owned()));
        let cmd = JqCommand::try_parse_from(argv).unwrap();
        let files = get_input_files(&cmd);
        (cmd, files)
    };
    let takes = |flags: &[&str], files: &[&PathBuf], min: u64| {
        let (cmd, files) = cmd(flags, files);
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(min)));
        let taken = several_lazy_windowed_files(&cmd, true, &files).map(|w| w.len());
        LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
        taken
    };
    assert_eq!(takes(&["-n"], &[&a, &b], 0), Some(2));
    assert_eq!(takes(&[], &[&a, &b, &a], 0), Some(3));
    // Fewer bytes than the minimum, one file, a file that is not UTF-8, a directory.
    assert_eq!(takes(&["-n"], &[&a, &b], 1 << 20), None);
    assert_eq!(takes(&["-n"], &[&a], 0), None);
    assert_eq!(takes(&["-n"], &[&a, &bad], 0), None);
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    assert_eq!(takes(&["-n"], &[&a, &sub], 0), None);
    // More files than are held open are opened when the run reaches them (#7197), and judged as
    // before: a file that is not UTF-8, a directory and a missing path turn the list down.
    let many: Vec<&PathBuf> = std::iter::repeat_n(&a, MAX_WINDOWED_FILES + 1).collect();
    assert_eq!(takes(&["-n"], &many, 0), Some(MAX_WINDOWED_FILES + 1));
    let mut with_bad = many.clone();
    with_bad.push(&bad);
    assert_eq!(takes(&["-n"], &with_bad, 0), None);
    let mut with_dir = many.clone();
    with_dir.push(&sub);
    assert_eq!(takes(&["-n"], &with_dir, 0), None);
    assert_eq!(
        takes(&["-n"], &many, 1 << 20),
        None,
        "under 4 MiB between them"
    );
    // A BOM at the front of the first file is skipped when it is opened.
    let bom = write("bom.json", b"\xef\xbb\xbf{\"a\":1}\n");
    let mut with_bom: Vec<&PathBuf> = vec![&bom];
    with_bom.extend(std::iter::repeat_n(&a, MAX_WINDOWED_FILES));
    assert_eq!(takes(&["-n"], &with_bom, 0), Some(MAX_WINDOWED_FILES + 1));
    // Every flag that reads the stream another way.
    assert_eq!(
        takes(&["-n"], &many[..MAX_WINDOWED_FILES], 0),
        Some(MAX_WINDOWED_FILES)
    );
    for flags in [
        &["-n", "-s"][..],
        &["-n", "--stream"],
        &["-n", "--seq"],
        &["-n", "-R"],
        &["-n", "--validate"],
        &["-n", "--stream-errors"],
    ] {
        assert_eq!(takes(flags, &[&a, &b], 0), None, "{flags:?}");
    }
    // A program that does not read `input`.
    let (plain, files) = cmd(&[], &[&a, &b]);
    LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
    assert!(several_lazy_windowed_files(&plain, false, &files).is_none());
    LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
}

/// #7024: [`check_file_text`] reads a block at a time, so a character a block ends inside is carried
/// to the next, and one the file ends inside is not UTF-8; a file that is is left at `start`; and a
/// file is blank when every byte, in every block, is JSON white space.
#[test]
fn check_file_text_carries_a_character_across_blocks_7024() {
    use std::io::Seek;
    let dir = tempfile::tempdir().expect("tempdir");
    let check = |bytes: &[u8], start: u64| {
        let path = dir.path().join("f");
        std::fs::write(&path, bytes).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let text = check_file_text(&mut file, start).expect("reads");
        if text.utf8 {
            assert_eq!(file.stream_position().unwrap(), start);
        }
        text
    };
    let utf8 = |bytes: &[u8], start: u64| Some(check(bytes, start).utf8);
    for cut in 1..4 {
        let mut bytes = vec![b'a'; UTF8_CHECK_BLOCK_BYTES - cut];
        bytes.extend("\u{1f600}".bytes());
        bytes.extend_from_slice(b"\n");
        assert_eq!(utf8(&bytes, 0), Some(true), "cut {cut}");
        bytes.truncate(UTF8_CHECK_BLOCK_BYTES - cut + 2);
        assert_eq!(utf8(&bytes, 0), Some(false), "cut {cut}, ended inside");
    }
    assert_eq!(utf8(b"\xef\xbb\xbf{}\n", 3), Some(true));
    assert_eq!(utf8(b"{}\xff\n", 0), Some(false));
    assert_eq!(utf8(b"", 0), Some(true));
    // Blank: white space alone, across a block's end; not blank: a byte past the first block.
    let mut spaces = vec![b' '; UTF8_CHECK_BLOCK_BYTES + 10];
    spaces[5] = b'\n';
    assert!(check(&spaces, 0).blank);
    spaces.push(b'1');
    assert!(!check(&spaces, 0).blank);
    assert!(check(b"", 0).blank);
    assert!(!check(b"\xef\xbb\xbf \n", 0).blank);
    assert!(check(b"\xef\xbb\xbf \n", 3).blank);
}

/// #6920, #7478: a named pipe (what `<(cmd)` is on some systems) pairs a reader with its writer when it
/// is opened, so a handle opened and dropped on the way to the route that reads it would take the
/// writer's bytes with it. Since #7478 the gate reads such a pipe as it reads one on standard input: a
/// pipe that ends before it holds two windows hands what it read to the route that reads it whole
/// ([`NAMED_PUSHBACK`]), which takes it for the same file list, and nothing is lost. A regular file
/// too small for the route is judged by `stat` and not opened.
#[cfg(unix)]
#[test]
fn the_gate_hands_a_short_named_pipe_on_whole_7478() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let fifo = dir.path().join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    assert!(made.success());
    let writer_path = fifo.clone();
    let writer = std::thread::spawn(move || std::fs::write(&writer_path, b"{\"a\":1}\n"));
    let cmd = JqCommand::try_parse_from(["jq", ".", fifo.to_str().expect("utf-8 path")]).unwrap();
    assert!(windowed_plain_file(&cmd).is_none());
    writer.join().expect("writer").expect("written");
    let (files, raws, failures) =
        take_named_pushback(&get_input_files(&cmd)).expect("the pipe's bytes are handed on");
    assert_eq!(files, get_input_files(&cmd));
    assert_eq!(raws, vec![b"{\"a\":1}\n".to_vec()]);
    assert!(failures.is_empty());
    // Taken once.
    assert!(take_named_pushback(&files).is_none());
}

/// #6920: the plain route reads a window at a time only for one regular file big enough to be
/// worth it, on a run that reads the stream in order. The file here is sparse, so only its size is
/// read: every other shape takes the route that reads the file whole.
#[test]
fn windowed_plain_file_takes_only_regular_files_big_enough_6920_7024() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let file = |name: &str, len: u64| {
        let path = dir.path().join(name);
        std::fs::File::create(&path)
            .and_then(|f| f.set_len(len))
            .expect("a sparse file");
        path.to_string_lossy().into_owned()
    };
    let big = file("big.json", window::min_windowed_file_bytes());
    let also_big = file("also-big.json", window::min_windowed_file_bytes() * 2);
    let small = file("small.json", window::min_windowed_file_bytes() - 1);
    let tiny = file("tiny.json", 100);
    let directory = dir.path().to_string_lossy().into_owned();
    let missing = dir
        .path()
        .join("missing.json")
        .to_string_lossy()
        .into_owned();
    let takes = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        windowed_plain_file(&cmd).is_some()
    };
    assert!(takes(&["jq", ".", &big]));
    assert!(takes(&["jq", "-c", "select(.a)", &big]));
    assert!(takes(&["jq", "-e", "--tab", "-S", ".a", &big]));
    // Not one regular file big enough.
    assert!(!takes(&["jq", ".", &small]));
    assert!(!takes(&["jq", ".", &directory]));
    assert!(!takes(&["jq", ".", &missing]));
    // (No path at all reads standard input, which is the test process's own: see
    // `windowed_regular_stdin_takes_only_a_big_regular_file_7024`.)
    // Standard input, named or not, is asked of the regular-file half of the gate
    // ([`windowed_source`]), not of `takes`: where the test process's own standard input is a
    // pipe that nobody closes (`cargo test` from a background shell, #7746), the gate turning it
    // down hands the run to the pipe route, which reads descriptor 0 for bytes that never come,
    // as jq's read would.
    let regular_half = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        windowed_source(&cmd, window::min_windowed_file_bytes()).is_some()
    };
    assert!(!regular_half(&["jq", ".", "-"]));
    // #7024: several regular files, 4 MiB or more between them, are one stream read a window at a
    // time; one that is not a regular file, or does not open, leaves the run to the route that
    // reads them whole and says why.
    assert!(takes(&["jq", ".", &big, &also_big]));
    assert!(takes(&["jq", ".", &big, &small, &big]));
    assert!(takes(&["jq", ".", &small, &small]), "between them 8 MiB");
    assert!(!takes(&["jq", ".", &big, &directory]));
    assert!(!takes(&["jq", ".", &big, &missing]));
    assert!(!takes(&["jq", ".", &big, "-"]));
    assert!(!takes(&["jq", ".", &big, "/dev/stdin"]));
    assert!(
        !takes(&["jq", ".", &tiny, &tiny]),
        "under 4 MiB between them"
    );
    let with_tinies = |n: usize| {
        let mut argv = vec!["jq", ".", big.as_str()];
        argv.extend(std::iter::repeat_n(tiny.as_str(), n));
        argv
    };
    assert!(
        takes(&with_tinies(MAX_WINDOWED_FILES - 1)),
        "as many files as it holds open"
    );
    // A longer list is opened a file at a time (#7024).
    assert!(takes(&with_tinies(MAX_WINDOWED_FILES)), "one more");
    assert!(takes(&with_tinies(300)), "many more");
    let mut long_with_missing = with_tinies(40);
    long_with_missing.push(missing.as_str());
    assert!(!takes(&long_with_missing), "one does not open");
    let mut long_with_directory = with_tinies(40);
    long_with_directory.push(directory.as_str());
    assert!(!takes(&long_with_directory), "one is no regular file");
    // The test's own standard input, named by path, is no regular file of 1 MiB (and is a file the
    // run already holds where it is one: never windowed from its start).
    assert!(!regular_half(&["jq", ".", "/dev/stdin"]));
    assert!(!regular_half(&["jq", ".", "/dev/fd/0"]));
    // #7446: a descriptor that holds one is, read from where its offset stands; standard output
    // and error are not, whatever they hold.
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let held = std::fs::File::open(&big).expect("open");
        let named = format!("/dev/fd/{}", held.as_raw_fd());
        assert!(takes(&["jq", ".", &named]), "{named}");
        // Asked of the lone-file gate itself, not of `takes`: where the test's standard output
        // or error is a pipe (CI), the gate turning them down hands the run to the named-pipe
        // route, and on Linux the path opens that pipe's reading end, whose read waits forever
        // for bytes nobody writes, as jq's would.
        for fd in ["/dev/fd/1", "/dev/fd/2"] {
            assert!(lone_regular_file(&[PathBuf::from(fd)], 0).is_none(), "{fd}");
        }
        assert!(!takes(&["jq", ".", "/dev/fd/x"]));
    }
    // A run that reads the stream whole or otherwise.
    for flags in [&["-s"][..], &["--validate"], &["--seq"], &["-n"]] {
        let mut argv = vec!["jq"];
        argv.extend(flags);
        argv.extend([".", big.as_str()]);
        assert!(!takes(&argv), "{flags:?}");
    }
}

/// #7746: the test above does not read the process's own standard input. It is run as a child of this
/// binary whose standard input is a pipe this test holds open and never writes to, where a read of
/// descriptor 0 waits for ever (`cargo test` from a background shell); the child is killed after a
/// minute, so a regression fails here instead of hanging the whole run.
#[cfg(unix)]
#[test]
fn the_lone_file_gate_test_ignores_an_open_stdin_pipe_7746() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    // The other test's path is taken from this module's (libtest's names leave the crate out),
    // and the child has to say that it ran one test: a name that matches nothing runs no test
    // and exits 0, which would pass here without reading anything (#7896).
    let module = module_path!();
    let name = format!(
        "{}::windowed_plain_file_takes_only_regular_files_big_enough_6920_7024",
        module.split_once("::").map_or(module, |(_, rest)| rest)
    );
    let mut child = Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", &name, "--test-threads=1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the test binary runs");
    // Held open: dropping it would end the child's standard input.
    let _writer = child.stdin.take();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill().expect("kill the hung child");
            child.wait().expect("reaped");
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let status = status.expect("the child read standard input and never returned");
    // A few lines, so the child was never held up writing them to a pipe nobody was reading.
    let mut text = String::new();
    let mut stdout = child.stdout.take().expect("the child's standard output");
    std::io::Read::read_to_string(&mut stdout, &mut text).expect("the child's report");
    assert!(status.success(), "{status}\n{text}");
    assert!(
        text.contains("running 1 test\n") && text.contains("test result: ok. 1 passed;"),
        "the child did not run exactly one test under the name {name}:\n{text}"
    );
}

/// #7262: a lone `--seq` file the whole-file route could not hold is that route's, which reports it before
/// it runs a record, rather than read a window at a time up to its bad record: a sparse file of 64 TiB,
/// where the file system allows one (APFS and ext4 do not agree on the largest file; the case is skipped
/// where `set_len` refuses it), and an injected length no allocation can hold.
#[cfg(unix)]
#[test]
fn a_seq_file_too_big_to_hold_is_left_to_the_whole_file_route_7262() {
    use clap::Parser;
    assert!(could_hold(1 << 20));
    assert!(!could_hold(u64::MAX));
    assert!(!could_hold(isize::MAX as u64 + 1));
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("sparse.seq");
    let mut bytes = b"\x1e{\"id\":0}\n\x1e{\"cut\n".to_vec();
    for n in 1..=600_000 {
        bytes.extend_from_slice(format!("\x1e{{\"id\":{n}}}\n").as_bytes());
    }
    std::fs::write(&path, &bytes).expect("written");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("opened");
    let huge = 64u64 << 40;
    if file.set_len(huge).is_err() || could_hold(huge) {
        return;
    }
    let path = path.to_string_lossy().into_owned();
    let cmd = JqCommand::try_parse_from(["jq", "--seq", "-c", ".id", path.as_str()]).unwrap();
    assert!(windowed_seq_file(&cmd).is_none());
    assert!(SEQ_PIPE_TAIL.with(|slot| slot.borrow().is_none()));
}

/// #7262: a lone `--seq` file the prepass turns down is read a window at a time, through a record
/// that is not plain (the stream's last, or a line of 70,000 warnings in the middle): since #7987's
/// step 8 jq's reader model reads it and nothing is handed to the whole-stream route.
#[cfg(unix)]
#[test]
fn a_lone_seq_file_with_a_bad_record_is_windowed_through_it_7262() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut records = Vec::new();
    let mut count = 0;
    while records.len() < window::min_windowed_file_bytes() as usize + 4096 {
        records.extend_from_slice(format!("\x1e{{\"n\":{count}}}\n").as_bytes());
        count += 1;
    }
    let cut: &[u8] = b"\x1e{\"cut\":\"x\n";
    // #7341: a line that draws more warnings than a stretch's walk keeps is one the windows
    // cannot carry on after (`nan` was, until then).
    let warns: Vec<u8> = [b"\x1e".as_slice(), &vec![b'}'; 70_000], b"\n"].concat();
    // #7987 step 8: nothing is handed on, and the windows give every value jq's reader yields:
    // each record's, and none of the bad one's.
    for (name, at, bad) in [
        ("last", records.len(), cut),
        ("middle", records.len() / 2, warns.as_slice()),
    ] {
        let at = records[at..]
            .iter()
            .position(|&b| b == 0x1e)
            .map_or(records.len(), |i| at + i);
        let stream = [&records[..at], bad, &records[at..]].concat();
        let path = dir.path().join(format!("{name}.seq"));
        std::fs::write(&path, &stream).expect("written");
        let path = path.to_string_lossy().into_owned();
        let cmd = JqCommand::try_parse_from(["jq", "--seq", ".n", path.as_str()]).unwrap();
        let (_, mut reader, _) = windowed_seq_file(&cmd).expect("windowed");
        let (mut values, mut notes) = (0, 0);
        while let Some((_, window)) = reader.next_window().expect("reads") {
            values += window.values.len();
            notes += window.notes.len();
        }
        assert_eq!(values, count, "{name}");
        assert_eq!(notes, if name == "last" { 1 } else { 70_000 }, "{name}");
        let handed = SEQ_PIPE_TAIL
            .with(|slot| slot.borrow().clone())
            .and_then(|slot| slot.borrow_mut().take());
        assert!(handed.is_none(), "{name}: nothing is handed on");
    }
}

/// #7322: a lone `--seq` file with a record that is not plain, the first one or one in the middle, and
/// plain records after it is read a window at a time from end to end: the windows give every plain
/// record, with the warning jq's reader has for the bad one where it met it, and nothing is handed to
/// the whole-stream route.
#[cfg(unix)]
#[test]
fn a_lone_seq_file_is_windowed_past_a_bad_record_7322() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut records = Vec::new();
    let mut count = 0;
    while records.len() < window::min_windowed_file_bytes() as usize + 4096 {
        records.extend_from_slice(format!("\x1e{{\"n\":{count}}}\n").as_bytes());
        count += 1;
    }
    let bad = b"\x1e{\"cut\":\"x\n";
    for (name, at) in [("first", 0), ("middle", records.len() / 2)] {
        let at = records[at..]
            .iter()
            .position(|&b| b == 0x1e)
            .map_or(records.len(), |i| at + i);
        let stream = [&records[..at], &bad[..], &records[at..]].concat();
        let path = dir.path().join(format!("{name}.seq"));
        std::fs::write(&path, &stream).expect("written");
        let path = path.to_string_lossy().into_owned();
        let cmd = JqCommand::try_parse_from(["jq", "--seq", ".n", path.as_str()]).unwrap();
        let (_, mut reader, _) = windowed_seq_file(&cmd).expect("windowed");
        let (mut values, mut warnings, mut longest) = (0, Vec::new(), 0);
        while let Some((_, window)) = reader.next_window().expect("reads") {
            // The warning comes after every value before the bad record and before every one after.
            for (met, warning) in &window.notes {
                let before = window.values.iter().filter(|&&(start, _)| start < *met);
                warnings.push((values + before.count(), warning.clone()));
            }
            values += window.values.len();
            longest = longest.max(window.raw.len());
        }
        assert_eq!(values, count, "{name}");
        let before = stream[..at].iter().filter(|&&b| b == 0x1e).count();
        let line = before + 2;
        assert_eq!(
            warnings,
            [(
                before,
                format!("jq: ignoring parse error: Truncated value at line {line}, column 1")
            )],
            "{name}"
        );
        assert!(longest < stream.len() / 2, "{name}: {longest}");
        let handed = SEQ_PIPE_TAIL
            .with(|slot| slot.borrow().clone())
            .and_then(|slot| slot.borrow_mut().take());
        assert!(handed.is_none(), "{name}: nothing is handed on");
    }
}

/// #7260: a lone `--seq` file is read a window at a time from 64 KiB, where the plain route waits for
/// 4 MiB: plain records with each RS blanked, and one with a record that is not plain through the gate
/// that carries on past it. A file under 64 KiB keeps the route that reads it whole, and so does a
/// plain JSON file of 64 KiB.
#[cfg(unix)]
#[test]
fn a_lone_seq_file_of_64_kib_is_windowed_7260() {
    use clap::Parser;
    let min = window::min_windowed_seq_file_bytes() as usize;
    assert!(min < window::min_windowed_file_bytes() as usize);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut records = Vec::new();
    let mut n = 0;
    while records.len() < min {
        records.extend_from_slice(format!("\x1e{{\"n\":{n}}}\n").as_bytes());
        n += 1;
    }
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("written");
        path.to_string_lossy().into_owned()
    };
    // (windowed, gated) for `args` over the file `path`.
    let route = |args: &[&str], path: &str| {
        let mut argv = vec!["jq"];
        argv.extend_from_slice(args);
        argv.push(path);
        let cmd = JqCommand::try_parse_from(argv).unwrap();
        let windowed = windowed_seq_file(&cmd);
        let gated = SEQ_PIPE_TAIL
            .with(|tail| tail.borrow_mut().take())
            .is_some();
        (windowed.is_some(), gated)
    };
    let good = write("good.seq", &records);
    assert_eq!(route(&["--seq", "."], &good), (true, false));
    let bad = write("bad.seq", &[b"\x1e{\"cut\n".as_slice(), &records].concat());
    assert_eq!(route(&["--seq", "."], &bad), (true, true));
    let mut short = records.clone();
    let last = short[..short.len() - 1]
        .iter()
        .rposition(|&b| b == 0x1e)
        .expect("a record");
    short.truncate(last);
    assert!(short.len() < min);
    let short = write("short.seq", &short);
    assert_eq!(route(&["--seq", "."], &short), (false, false));
    // The plain route's own minimum is unchanged.
    let plain = write(
        "plain.json",
        &records
            .iter()
            .map(|&b| if b == 0x1e { b' ' } else { b })
            .collect::<Vec<_>>(),
    );
    let cmd = JqCommand::try_parse_from(["jq", ".", plain.as_str()]).unwrap();
    assert!(windowed_plain_file(&cmd).is_none());
}

/// #7082: `--seq` reads a window at a time only for one regular file, or several, of RFC 7464's own framing that is
/// big enough to be worth it, on a run that reads the records in order. Anything else, whatever is wrong
/// with it, is left to the route that walks the stream whole, except that a lone file is read as a pipe
/// is up to its first record that is not plain (#7262).
#[test]
fn windowed_seq_file_takes_only_framed_streams_7082() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut records = Vec::new();
    let mut n = 0;
    while records.len() < window::min_windowed_file_bytes() as usize {
        records.push(0x1e);
        records.extend_from_slice(
            format!("{{\"n\":{n},\"pad\":\"{}\"}}\n", "x".repeat(60)).as_bytes(),
        );
        n += 1;
    }
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("written");
        path.to_string_lossy().into_owned()
    };
    let good = write("good.seq", &records);
    // How the run reads it: vouched for by the prepass, read as a pipe is up to its first record that is
    // not plain (#7262, a lone file), or neither (the whole-file route).
    let route = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        let windowed = windowed_seq_file(&cmd).is_some();
        let gated = SEQ_PIPE_TAIL
            .with(|tail| tail.borrow_mut().take())
            .is_some();
        // #7279: several files read a window at a time up to the first that is not plain.
        let stops = SEQ_FILES_TAIL
            .with(|tail| tail.borrow_mut().take())
            .is_some();
        (windowed && !gated && !stops, windowed && gated)
    };
    let takes = |argv: &[&str]| route(argv).0;
    let gates = |argv: &[&str]| route(argv).1;
    assert!(takes(&["jq", "--seq", ".", &good]));
    assert!(takes(&["jq", "--seq", "-c", "select(.n > 3)", &good]));
    assert!(!gates(&["jq", "--seq", ".", &good]));
    // Not a framed stream: each of these needs the walk of jq's reader, or has a fault.
    let mut cut = records.clone();
    cut.pop();
    let mut leading = b"x".to_vec();
    leading.extend(&records);
    let mut bad_middle = records.clone();
    let mid = bad_middle.len() / 2;
    let at = bad_middle[mid..].iter().position(|&b| b == b'{').unwrap() + mid;
    bad_middle[at] = b'}';
    let mut rs_inside = records.clone();
    let at = rs_inside.iter().position(|&b| b == b'\n').unwrap();
    rs_inside[at] = 0x1e;
    let mut bom = b"\xef\xbb\xbf".to_vec();
    bom.extend(&records);
    let mut invalid = records.clone();
    invalid[100] = 0xff;
    // A last record that is not a document, found by the probe of the end before the pass.
    let mut bad_last = records.clone();
    bad_last.extend_from_slice(b"\x1e{\"n\":}\n");
    // ... and bytes that are not UTF-8 in the last record, which the validator turns down too.
    let mut invalid_last = records.clone();
    invalid_last.extend_from_slice(b"\x1e\"\xff\"\n");
    for (name, bytes) in [
        ("cut", cut),
        ("leading", leading),
        ("bad_middle", bad_middle),
        ("rs_inside", rs_inside),
        ("bom", bom),
        ("invalid", invalid),
        ("bad_last", bad_last),
        ("invalid_last", invalid_last),
        (
            "plain",
            records
                .iter()
                .map(|&b| if b == 0x1e { b' ' } else { b })
                .collect(),
        ),
        ("empty_tail", {
            let mut v = records.clone();
            v.push(0x1e);
            v
        }),
    ] {
        let path = write(name, &bytes);
        assert!(!takes(&["jq", "--seq", ".", &path]), "{name}");
        // #7262: a lone file is read as a pipe is up to its first record that is not plain.
        assert!(gates(&["jq", "--seq", ".", &path]), "{name}");
    }
    // The size and shape gates are the plain route's.
    let small = write("small.seq", &records[..1000]);
    assert!(!takes(&["jq", "--seq", ".", &small]));
    let small_cut = write("small_cut.seq", &records[..999]);
    assert!(!gates(&["jq", "--seq", ".", &small_cut]));
    // #7218: several files are windowed when each is framed on its own, and not when one is not.
    assert!(takes(&["jq", "--seq", ".", &good, &good]));
    let cut = write("cut.seq", &records[..records.len() - 1]);
    assert!(!takes(&["jq", "--seq", ".", &good, &cut]));
    assert!(!takes(&["jq", "--seq", ".", &cut, &good]));
    // #7279, #7341: a list with a file that is not plain is read a window at a time all the way
    // through: the gate reads what is not plain through jq's reader model, and nothing is handed
    // to the route that reads the files whole. A last record without its line break is read
    // (jq 1.8.2's answer, which #7718 follows where jq 1.7.1 drops it at the end of the input).
    let reads_through = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        let (_, mut reader, _) = windowed_seq_file(&cmd)?;
        let mut values = 0;
        while let Some((_, window)) = reader.next_window().expect("reads") {
            values += window.values.len();
        }
        let handed_on = SEQ_FILES_TAIL
            .with(|slot| slot.borrow_mut().take())
            .and_then(|slot| slot.borrow_mut().take())
            .is_some();
        Some((values, handed_on))
    };
    assert_eq!(
        reads_through(&["jq", "--seq", ".", &good, &cut]),
        Some((2 * n, false))
    );
    assert_eq!(
        reads_through(&["jq", "--seq", ".", &good, &good, &cut, &good]),
        Some((4 * n, false))
    );
    assert_eq!(
        reads_through(&["jq", "--seq", ".", &cut, &good]),
        Some((2 * n, false))
    );
    // ... and not read as a pipe is either: a lone source only.
    assert!(!gates(&["jq", "--seq", ".", &good, &cut]));
    assert!(gates(&["jq", "--seq", ".", &cut]));
    let missing = dir.path().join("missing.seq");
    assert!(!takes(&[
        "jq",
        "--seq",
        ".",
        &good,
        &missing.to_string_lossy()
    ]));
    assert!(!takes(&["jq", "--seq", ".", "/dev/stdin"]));
    // The runs that read the stream whole or otherwise.
    for flags in [&["-s"][..], &["--validate"], &["-n"]] {
        let mut argv = vec!["jq", "--seq"];
        argv.extend(flags);
        argv.extend([".", good.as_str()]);
        assert!(!takes(&argv), "{flags:?}");
        let mut argv = vec!["jq", "--seq"];
        argv.extend(flags);
        argv.extend([".", cut.as_str()]);
        assert!(!gates(&argv), "{flags:?}");
    }
    // The plain route does not take a `--seq` stream, nor this one a plain stream's gate.
    let plain = JqCommand::try_parse_from(["jq", "--seq", ".", good.as_str()]).unwrap();
    assert!(windowed_plain_file(&plain).is_none());
}

/// #7024: the producer of `-R`'s lines over several files read a window at a time gives what it
/// gives over the same files read whole, for windows of every small size, so a window that ends at
/// a file's last line break, at its last byte, or a file of several windows followed by a line it
/// left open all meet the seam on purpose.
#[test]
fn several_windowed_files_give_the_lines_the_whole_files_give_7024() {
    let drain = |mut producer: jq::InputProducer| {
        let mut out = Vec::new();
        loop {
            match producer() {
                jq::ProducedInput::Document(value, tag, line) => {
                    out.push(format!("{tag}:{line}:{value:?}"));
                }
                jq::ProducedInput::End(end) => {
                    out.push(format!("end {end:?}"));
                    return out;
                }
                jq::ProducedInput::Error(error, at) => {
                    out.push(format!("error {error:?} {at:?}"));
                }
            }
        }
    };
    let shapes: &[&[&[u8]]] = &[
        &[b"a1\na2", b"b1\nb2\n"],
        &[b"a1\na2\n", b"b1\nb2"],
        &[b"a1\na2", b"", b"c1"],
        &[b"long line one\nlong line two\nopen", b"", b"", b"x\ny\n"],
        &[b"\n\n\n", b"\n", b"tail"],
        &[b"one\n", b"two\n", b"three"],
        &[b"x\xc3", b"\xa9y\n", b"\xef\xbb\xbfz"],
        &[b"", b"only\n", b""],
        &[b"ends open", b""],
    ];
    for files in shapes {
        let whole: Vec<(u32, String)> = files
            .iter()
            .enumerate()
            .map(|(at, bytes)| (at as u32, raw_window_text(bytes.to_vec())))
            .collect();
        let want = drain(lazy_raw_producer_windowed(whole, Some(Vec::new()), None));
        for block in 1..=8 {
            let windows = files
                .iter()
                .map(|bytes| {
                    Some(window::LineWindows::new(
                        Box::new(std::io::Cursor::new(bytes.to_vec())),
                        Some(bytes.len() as u64),
                        block,
                        Vec::new(),
                    ))
                })
                .collect();
            let texts = (0..files.len())
                .map(|at| (at as u32, String::new()))
                .collect();
            let got = drain(lazy_raw_producer_windowed(texts, Some(windows), None));
            assert_eq!(got, want, "{files:?} at block {block}");
        }
    }
}

/// #7323: a pipe's probe, carried into `-R`'s windows, is the first window whole, and its text is
/// dropped before the next window is read, so the two are never held together (the probe and a
/// window beside it held twice what a window over a file does).
#[test]
fn raw_window_text_is_dropped_before_the_next_window_is_read_7323() {
    let probe = b"one\ntwo\nthree\nfour\nfi".to_vec();
    let rest = b"ve\nsix\nseven\neight\nnine\nten".to_vec();
    let mut windows = window::LineWindows::new(
        Box::new(std::io::Cursor::new(rest.clone())),
        None,
        4,
        probe.clone(),
    );
    let first = windows
        .next_window(None, |_| panic!("a cursor does not fail"))
        .map(raw_window_text)
        .expect("the probe is a window");
    assert_eq!(
        first, "one\ntwo\nthree\nfour\n",
        "the probe up to its last line break"
    );
    LAZY_RAW_HELD_AT_READ.with(|n| n.set(0));
    let mut producer =
        lazy_raw_producer_windowed(vec![(0, first)], Some(vec![Some(windows)]), None);
    let mut lines = Vec::new();
    let end = loop {
        match producer() {
            jq::ProducedInput::Document(OwnedValue::String(line), _, _) => {
                lines.push(line.to_string());
            }
            jq::ProducedInput::End(end) => break end,
            other => panic!("unexpected {other:?}"),
        }
    };
    let text = [probe, rest].concat();
    let want: Vec<String> = String::from_utf8(text)
        .unwrap()
        .split('\n')
        .map(str::to_string)
        .collect();
    assert_eq!(lines, want);
    assert_eq!(end, None, "the last line has no line break");
    assert_eq!(
        LAZY_RAW_HELD_AT_READ.with(std::cell::Cell::get),
        0,
        "a window was read while the text before it was held"
    );
}

/// #7024: `-R` over several regular files, 4 MiB or more between them and up to as many as the
/// plain route holds open, is read a window at a time, one source a file; a list with a path that is
/// not a regular file, one that is too small between them, or too long, is read whole.
#[test]
fn raw_windowed_sources_take_several_regular_files_7024() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let file = |name: &str, len: u64| {
        let path = dir.path().join(name);
        std::fs::File::create(&path)
            .and_then(|f| f.set_len(len))
            .expect("a sparse file");
        path.to_string_lossy().into_owned()
    };
    let half = file("half.txt", window::min_windowed_file_bytes() / 2);
    let other = file("other.txt", window::min_windowed_file_bytes() / 2);
    let tiny = file("tiny.txt", 1);
    let directory = dir.path().to_string_lossy().into_owned();
    let missing = dir
        .path()
        .join("missing.txt")
        .to_string_lossy()
        .into_owned();
    let sources = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        raw_windowed_sources(&cmd, &get_input_files(&cmd)).map(|sources| sources.len())
    };
    assert_eq!(sources(&["jq", "-R", ".", &half, &other]), Some(2));
    assert_eq!(
        sources(&["jq", "-nR", "inputs", &half, &tiny, &other]),
        Some(3)
    );
    assert_eq!(
        sources(&["jq", "-R", ".", &half, &tiny]),
        None,
        "under 4 MiB between them"
    );
    for shape in [&directory, &missing, "-", "/dev/stdin"] {
        assert_eq!(
            sources(&["jq", "-R", ".", &half, &other, shape]),
            None,
            "{shape}"
        );
    }
    let with_tinies = |n: usize| {
        let mut argv = vec!["jq", "-R", ".", half.as_str(), other.as_str()];
        argv.extend(std::iter::repeat_n(tiny.as_str(), n));
        argv
    };
    assert_eq!(
        sources(&with_tinies(MAX_WINDOWED_FILES - 2)),
        Some(MAX_WINDOWED_FILES)
    );
    // More than it holds open: each is opened when the run reaches it, and judged as before.
    assert_eq!(
        sources(&with_tinies(MAX_WINDOWED_FILES - 1)),
        Some(MAX_WINDOWED_FILES + 1)
    );
    let mut long = with_tinies(MAX_WINDOWED_FILES + 8);
    assert_eq!(sources(&long), Some(MAX_WINDOWED_FILES + 10));
    for shape in [&directory, &missing, "-", "/dev/stdin"] {
        long.push(shape);
        assert_eq!(sources(&long), None, "a long list with {shape}");
        long.pop();
    }
    let mut under = vec!["jq", "-R", ".", tiny.as_str()];
    under.extend(std::iter::repeat_n(tiny.as_str(), MAX_WINDOWED_FILES + 8));
    assert_eq!(
        sources(&under),
        None,
        "a long list under 4 MiB between them"
    );
    for flags in [&["-s"][..], &["--validate"], &["--stream"], &["--seq"]] {
        let mut argv = vec!["jq", "-R"];
        argv.extend(flags);
        argv.extend([".", half.as_str(), other.as_str()]);
        assert_eq!(sources(&argv), None, "{flags:?}");
    }
    assert_eq!(sources(&["jq", ".", &half, &other]), None, "not -R");
}

/// #7023: `-R` reads a window at a time only for one regular file big enough to be worth it, on a
/// run that reads the lines in order, and the plain route's gate agrees on which files those are.
#[test]
fn lone_raw_windowed_file_takes_only_a_lone_regular_file_7023() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let file = |name: &str, len: u64| {
        let path = dir.path().join(name);
        std::fs::File::create(&path)
            .and_then(|f| f.set_len(len))
            .expect("a sparse file");
        path.to_string_lossy().into_owned()
    };
    let big = file("big.txt", window::min_windowed_file_bytes());
    let small = file("small.txt", window::min_windowed_file_bytes() - 1);
    let directory = dir.path().to_string_lossy().into_owned();
    let missing = dir
        .path()
        .join("missing.txt")
        .to_string_lossy()
        .into_owned();
    let takes = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        lone_raw_windowed_file(&cmd, &get_input_files(&cmd)).is_some()
    };
    assert!(takes(&["jq", "-R", ".", &big]));
    assert!(takes(&["jq", "-nR", "inputs", &big]));
    assert!(takes(&["jq", "-R", "--arg", "a", "1", "length", &big]));
    // Not one regular file big enough, as the plain route's gate judges it.
    for shape in [&small, &directory, &missing, "-", "/dev/stdin", "/dev/fd/0"] {
        assert!(!takes(&["jq", "-R", ".", shape]), "{shape}");
    }
    assert!(!takes(&["jq", "-R", "."]));
    assert!(!takes(&["jq", "-R", ".", &big, &big]));
    // A run that is not `-R`, or reads the stream another way.
    assert!(!takes(&["jq", ".", &big]));
    for flags in [
        &["-s"][..],
        &["--validate"],
        &["--stream"],
        &["--stream-errors"],
        &["--seq"],
    ] {
        let mut argv = vec!["jq", "-R"];
        argv.extend(flags);
        argv.extend([".", big.as_str()]);
        assert!(!takes(&argv), "{flags:?}");
    }
    // The two gates judge a file the same way.
    for shape in [&big, &small, &directory, &missing] {
        let cmd = JqCommand::try_parse_from(["jq", ".", shape.as_str()]).unwrap();
        let raw = JqCommand::try_parse_from(["jq", "-R", ".", shape.as_str()]).unwrap();
        assert_eq!(
            windowed_plain_file(&cmd).is_some(),
            lone_raw_windowed_file(&raw, &get_input_files(&raw)).is_some(),
            "{shape}"
        );
    }
}

/// #7024: a standard input is windowed only when it is a regular file with the route's minimum or more
/// left from its offset (4 MiB for the plain route, #7260: 64 KiB for `--seq`) that the run does not
/// also write to.
#[cfg(unix)]
#[test]
fn windowed_regular_stdin_takes_only_a_big_regular_file_7024() {
    use std::io::{Seek, SeekFrom, Write};
    let at = |len: u64, offset: u64| {
        let mut file = tempfile::tempfile().expect("tempfile");
        file.set_len(len).expect("set_len");
        file.seek(SeekFrom::Start(offset)).expect("seek");
        file
    };
    assert_eq!(window::min_windowed_seq_file_bytes(), 16 << 10);
    for min in [
        window::min_windowed_file_bytes(),
        window::min_windowed_seq_file_bytes(),
    ] {
        assert!(windowed_regular_stdin(at(min, 0), false, min).is_some());
        assert!(windowed_regular_stdin(at(min * 2, min), false, min).is_some());
        // Under the minimum, or under it from the offset, or an offset past the end.
        assert!(windowed_regular_stdin(at(min - 1, 0), false, min).is_none());
        assert!(windowed_regular_stdin(at(min * 2, min + 1), false, min).is_none());
        assert!(windowed_regular_stdin(at(10, 20), false, min).is_none());
        // A file the run writes to as well.
        assert!(windowed_regular_stdin(at(min, 0), true, min).is_none());
        // A pipe is not a file.
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        writer.write_all(b"{}").expect("write");
        assert!(windowed_regular_stdin(
            std::fs::File::from(std::os::fd::OwnedFd::from(reader)),
            false,
            min
        )
        .is_none());
    }
}

/// #7024: a read the probe of a pipe made that failed before 4 MiB is the whole route's to take up,
/// as it would have taken it up had it made the read itself: the bytes before the failure are the
/// input, and the run ends with jq's exit 2 and no message (#7126).
#[test]
fn a_probe_that_failed_short_is_noted_by_the_whole_route_7024() {
    INPUT_READ_FAILED.with(|failed| failed.set(false));
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(b"1\n".to_vec()));
    STDIN_PUSHBACK_ERROR.with(|slot| {
        *slot.borrow_mut() = Some(std::io::Error::other("gone"));
    });
    assert_eq!(read_stdin_bytes().expect("the bytes read"), b"1\n");
    assert!(INPUT_READ_FAILED.with(std::cell::Cell::get));
    assert!(STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow().is_none()));
    INPUT_READ_FAILED.with(|failed| failed.set(false));
}

/// #7024: a pipe is windowed once a first read finds 4 MiB in it; one that ends sooner hands what
/// it held to the route that reads it whole, as if that route had read it.
#[cfg(unix)]
#[test]
fn a_pipe_is_windowed_only_once_it_holds_the_minimum_7024() {
    use std::io::Write;
    let piped = |bytes: &[u8]| {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        writer.write_all(bytes).expect("write");
        drop(writer);
        std::fs::File::from(std::os::fd::OwnedFd::from(reader))
    };
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    assert!(windowed_pipe(piped(b"1 2 3\n"), 64).is_none());
    assert_eq!(
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()),
        Some(b"1 2 3\n".to_vec())
    );
    let stream = b"{\"a\":1}\n".repeat(20);
    let (files, mut reader, reread) = windowed_pipe(piped(&stream), 64).expect("windowed");
    assert_eq!(files.len(), 0);
    assert!(STDIN_PUSHBACK.with(|slot| slot.borrow().is_none()));
    let mut count = 0;
    while let Some((_, window)) = reader.next_window().expect("reads") {
        count += window.values.len();
    }
    assert_eq!(count, 20);
    assert_eq!(reread.stream_fault(), None);
}

/// #7260: the plain route's probe reads a pipe in blocks, every byte of it in order, and hands a pipe
/// that ends short of the minimum on as the one buffer it would have read, its blocks joined.
#[cfg(unix)]
#[test]
fn a_pipes_probe_is_read_in_blocks_and_joined_when_short_7260() {
    use std::io::Write;
    let piped = |bytes: &[u8]| {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        writer.write_all(bytes).expect("write");
        drop(writer);
        std::fs::File::from(std::os::fd::OwnedFd::from(reader))
    };
    let stream: Vec<u8> = (0..200u8).collect();
    let blocks = probe_stdin_pipe_blocks(&piped(&stream), 100, 30).expect("the minimum");
    assert_eq!(
        blocks.iter().map(Vec::len).collect::<Vec<_>>(),
        [30, 30, 30, 10]
    );
    assert_eq!(Vec::from(blocks).concat(), stream[..100]);
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    assert!(probe_stdin_pipe_blocks(&piped(&stream[..95]), 100, 30).is_none());
    assert_eq!(
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()),
        Some(stream[..95].to_vec())
    );
    assert!(STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow().is_none()));
}

/// #7024: `-R` over a pipe on standard input reads it a window at a time only once it holds the
/// minimum, and its lines are the pipe's bytes, the probe's first; a shorter pipe hands what it held to
/// the route that reads it whole.
#[cfg(unix)]
#[test]
fn a_raw_pipe_is_windowed_only_once_it_holds_the_minimum_7024() {
    use std::io::Write;
    let piped = |bytes: &[u8]| {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        writer.write_all(bytes).expect("write");
        drop(writer);
        std::fs::File::from(std::os::fd::OwnedFd::from(reader))
    };
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    assert!(raw_windowed_pipe(piped(b"a\nb\n"), 64).is_none());
    assert_eq!(
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()),
        Some(b"a\nb\n".to_vec())
    );
    assert!(STDIN_PUSHBACK_ERROR
        .with(|slot| slot.borrow_mut().take())
        .is_none());
    // A stream with a last line that has no line break, cut by the probe in the middle of a line.
    let mut stream = b"line one\n".repeat(30);
    stream.extend_from_slice(b"no break");
    let (reader, len, front) = raw_windowed_pipe(piped(&stream), 64).expect("windowed");
    assert_eq!((len, front.as_slice()), (None, &stream[..64]));
    assert!(STDIN_PUSHBACK.with(|slot| slot.borrow().is_none()));
    let mut windows = window::LineWindows::new(reader, len, 16, front);
    let mut read = Vec::new();
    while let Some(bytes) = windows.next_window(None, |error| panic!("{error}")) {
        assert!(
            bytes.ends_with(b"\n") || windows.finished(),
            "a window ends at a line break"
        );
        read.extend(bytes);
    }
    assert_eq!(read, stream);
}

/// #7024: `-R` over a regular file on standard input reads what is left of it from the offset the
/// descriptor stands at, and only when the minimum is left from there; it reads to the end the file has
/// when the reads get there, as the whole route does, so lines appended meanwhile are read too.
#[cfg(unix)]
#[test]
fn a_redirected_raw_file_is_windowed_from_its_offset_7024() {
    use std::io::{Seek, SeekFrom, Write};
    let bytes: Vec<u8> = (0..100u8)
        .map(|i| if i % 10 == 9 { b'\n' } else { b'a' + i % 10 })
        .collect();
    let mut file = tempfile::tempfile().expect("tempfile");
    file.write_all(&bytes).expect("write");
    let meta = file.metadata().expect("metadata");
    file.seek(SeekFrom::Start(41)).expect("seek");
    assert!(raw_windowed_regular_stdin(file.try_clone().expect("dup"), &meta, 60).is_none());
    file.seek(SeekFrom::Start(33)).expect("seek");
    let (reader, len, front) =
        raw_windowed_regular_stdin(file.try_clone().expect("dup"), &meta, 60).expect("windowed");
    assert_eq!((len, front.len()), (None, 0));
    let mut windows = window::LineWindows::new(reader, len, 8, front);
    let mut read = windows
        .next_window(None, |error| panic!("{error}"))
        .expect("a first window");
    // A writer appends a line after the run started reading.
    std::os::unix::fs::FileExt::write_at(&file, b"more\n", 100).expect("append");
    while let Some(window) = windows.next_window(None, |error| panic!("{error}")) {
        read.extend(window);
    }
    let mut grown = bytes[33..].to_vec();
    grown.extend_from_slice(b"more\n");
    assert_eq!(read, grown);
    // The descriptor is shared, so it is left where the windows ended: here, at the end.
    assert_eq!(file.stream_position().expect("position"), 105);
}

/// #7024: a standard input that was not opened for reading (`jq . 0>file`, `jq . 0> >(cat)`) is not
/// windowed, whatever its size: Rust's own standard input reads it as empty, which is the answer the
/// route that reads it whole has always given, where a window's read would report `EBADF`.
#[cfg(unix)]
#[test]
fn a_stdin_not_open_for_reading_is_left_to_the_whole_route_7024() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("big.txt");
    std::fs::write(&path, b"line\n".repeat(40)).expect("write");
    let mut written = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open for writing");
    let meta = written.metadata().expect("metadata");
    assert!(regular_stdin_left(&mut written, &meta, 64).is_none());
    let mut readable = std::fs::File::open(&path).expect("open");
    assert_eq!(regular_stdin_left(&mut readable, &meta, 64), Some((0, 200)));
    // The write end of a pipe, as standard input: the probe reads it as an empty pipe, with no failure.
    let (_reader, mut writer) = std::io::pipe().expect("pipe");
    writer.write_all(b"x").expect("write");
    let writer = std::fs::File::from(std::os::fd::OwnedFd::from(writer));
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    assert!(probe_stdin_pipe(&writer, 64).is_none());
    assert_eq!(
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()),
        Some(Vec::new())
    );
    assert!(STDIN_PUSHBACK_ERROR
        .with(|slot| slot.borrow_mut().take())
        .is_none());
}

/// #7412: `-R` reads a pipe a window at a time once it holds one window (256 KiB), not four: the
/// probe is the run's first window, and its buffer is the probe's size, so the run holds a window
/// and not four. A pipe a byte short of it is read whole.
#[cfg(unix)]
#[test]
fn a_raw_pipe_is_windowed_from_one_window_7412() {
    use std::io::Write;
    let min = raw_window_min_pipe_bytes();
    assert_eq!(min, 256 << 10);
    assert_eq!(min, lazy_window_bytes() as u64);
    let pipe_of = |len: usize| {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        let bytes = b"0123456789abcde\n".repeat(len.div_ceil(16))[..len].to_vec();
        let feeder = std::thread::spawn(move || writer.write_all(&bytes).expect("write"));
        let reader = std::fs::File::from(std::os::fd::OwnedFd::from(reader));
        let windowed = raw_windowed_pipe(reader, min);
        feeder.join().expect("feeder");
        windowed
    };
    let usize_min = usize::try_from(min).expect("a window fits");
    let (_, len, front) = pipe_of(usize_min).expect("a window is windowed");
    assert_eq!(
        (len, front.len(), front.capacity()),
        (None, usize_min, usize_min)
    );
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    assert!(
        pipe_of(usize_min - 1).is_none(),
        "a byte short is read whole"
    );
    assert_eq!(
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take().map(|held| held.len())),
        Some(usize_min - 1)
    );
}

/// #7024: every flag that has `-R` read its input whole keeps standard input off the windowed route
/// too, without reading it: [`raw_windowed_source`] returns before it looks at standard input.
#[test]
fn raw_window_flags_keep_the_whole_route_for_stdin_too_7024() {
    use clap::Parser;
    let parse = |flags: &[&str]| {
        let mut argv = vec!["jq"];
        argv.extend(flags);
        argv.push(".");
        JqCommand::try_parse_from(argv).unwrap()
    };
    assert!(raw_window_flags(&parse(&["-R"])));
    assert!(raw_window_flags(&parse(&["-R", "-n"])));
    assert!(!raw_window_flags(&parse(&[])));
    for flags in [
        &["-R", "-s"][..],
        &["-R", "--stream"],
        &["-R", "--stream-errors"],
        &["-R", "--seq"],
        &["-R", "--validate"],
        &["-R", "--input-dsv", ","],
    ] {
        let cmd = parse(flags);
        assert!(!raw_window_flags(&cmd), "{flags:?}");
        STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
        assert!(raw_windowed_source(&cmd, &[]).is_none(), "{flags:?}");
        assert!(
            STDIN_PUSHBACK.with(|slot| slot.borrow().is_none()),
            "{flags:?} reads nothing from standard input"
        );
    }
}

/// #6451: [`lone_lazy_read`] admits only what the lone source's branch of [`get_inputs`] takes
/// the lazy route on: a front is started on for no run flag that would read the source another
/// way, and every flag that leaves the read alone reads the same with and without one.
#[test]
fn lone_lazy_read_is_the_lone_source_route_6451() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |flags: &[&str], front: Option<usize>| {
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(front));
        let seen = observe_inputs_with(
            dir.path(),
            &[b"1 2 [3] {\"a\":4} 5\n6\n"],
            flags,
            false,
            Some(4),
        );
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(None));
        seen.0
    };
    let starts = || LONE_FRONT_STARTS.with(std::cell::Cell::get);
    let path = dir.path().join("other.json");
    std::fs::write(&path, b"1 2 [3] {\"a\":4} 5\n6\n").unwrap();
    let path = path.to_string_lossy().into_owned();
    for flags in [
        &["-s"][..],
        &["--stream"],
        &["--stream-errors"],
        &["--seq"],
        &["-R"],
        &["--validate"],
        &["--input-dsv", ","],
    ] {
        use clap::Parser;
        let mut argv = vec!["jq", "-n"];
        argv.extend(flags);
        argv.extend(["inputs", path.as_str()]);
        let cmd = JqCommand::try_parse_from(argv).unwrap();
        let before = starts();
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(Some(19)));
        LAZY_CHUNK_BYTES.with(|c| c.set(Some(4)));
        let (mut open_failed, mut opened) = (false, Vec::new());
        let _ = get_inputs(&cmd, true, true, &mut open_failed, &mut opened);
        LAZY_PREFIX_OVERRIDE.with(|c| c.set(None));
        LAZY_CHUNK_BYTES.with(|c| c.set(None));
        LAZY_JSON_INPUTS.with(|slot| *slot.borrow_mut() = None);
        LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = None);
        LAZY_STREAM_INPUTS.with(|slot| *slot.borrow_mut() = None);
        assert_eq!(starts(), before, "{flags:?} reads its source another way");
    }
    for flags in [
        &[][..],
        &["-c"],
        &["-r"],
        &["-a"],
        &["-S"],
        &["-e"],
        &["--tab"],
        &["-j"],
    ] {
        let before = starts();
        let front = observe(flags, Some(19));
        assert_eq!(starts(), before + 1, "{flags:?} starts on the front");
        assert_eq!(front, observe(flags, None), "{flags:?}");
    }
}

/// #5853: a stream that turns malformed reads the same whether its clean start is converted
/// lazily and the rest handed to the eager loop, or the whole stream is read eagerly: every
/// document and error `input` pops and the `(at ...)` marker (source and line) after each pop,
/// through and past the end. The streams put one fault of each kind at
/// every byte position of short clean streams (#5958). The pin must be able to fail: it does with the
/// handoff cut at the end of a bare token the fault completes (`lazy_json_scan` not backing
/// off), or with the lazy documents left out of an error's "documents before it".
#[test]
fn a_lazy_prefix_with_an_eager_handoff_reads_as_the_eager_route_does_5853() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observe = |bytes: &[u8], lazy_off: bool, chunk: Option<usize>| {
        observe_inputs(dir.path(), &[bytes], lazy_off, chunk)
    };
    let docs: [&[u8]; 6] = [b"1", b"\"a\"", b"[1,2]", b"{\"a\":null}", b"true", b"-0.5"];
    let seps: [&[u8]; 3] = [b"\n", b" ", b"\r\n"];
    let faults: [&[u8]; 14] = [
        b"}",
        b"]",
        b"x",
        b"nan",
        b"1e1000",
        b"007",
        b"\"unclosed",
        b"\0",
        b"\xef\xbb\xbf",
        b"\xff",
        b"[1,]",
        b"{\"a\"}",
        b"'",
        b"3}",
    ];
    let mut bases: Vec<Vec<u8>> = Vec::new();
    for (i, a) in docs.iter().enumerate() {
        for b in &docs[i..] {
            for sep in seps {
                for end in [&b""[..], b"\n"] {
                    bases.push([*a, sep, *b, end].concat());
                }
            }
        }
    }
    bases.push([docs[0], b"\n", docs[1], b"\n", docs[2], b"\n", docs[4]].concat());
    let (mut checked, mut lazy_prefixes) = (0usize, 0usize);
    for base in &bases {
        for at in 0..=base.len() {
            for fault in faults {
                let stream = [&base[..at], fault, &base[at..]].concat();
                let (eager, eager_lazy) = observe(&stream, true, None);
                assert_eq!(eager_lazy, 0, "the reference route is eager");
                // Scanned in one chunk, and a document at a time (#5856).
                for chunk in [None, Some(1)] {
                    let (hybrid, lazy_documents) = observe(&stream, false, chunk);
                    assert_eq!(
                        hybrid,
                        eager,
                        "{:?} (a lazy prefix of {lazy_documents}, chunks of {chunk:?})",
                        String::from_utf8_lossy(&stream)
                    );
                    checked += 1;
                    lazy_prefixes += usize::from(lazy_documents > 0);
                }
            }
        }
    }
    assert!(checked > 5000, "{checked} streams");
    assert!(
        lazy_prefixes > 1000,
        "{lazy_prefixes} streams kept a lazy prefix"
    );
    // Two faults in one stream: the eager loop resumes after the first and meets the second,
    // so the parse errors' "documents before it" counts are several (`lazy_tail_items`).
    let more: [&[u8]; 5] = [b"}", b"x", b"007", b"3}", b"\"unclosed"];
    let (mut pairs, mut lazy_pairs) = (0usize, 0usize);
    for base in [&b"1\n[2]\n"[..], b"\"a\" {\"a\":null}", b"[1,2] true\n"] {
        for at in 0..=base.len() {
            for first in more {
                let once = [&base[..at], first, &base[at..]].concat();
                for then in 0..=once.len() {
                    for second in more {
                        let stream = [&once[..then], second, &once[then..]].concat();
                        let (eager, _) = observe(&stream, true, None);
                        let chunk = Some(3);
                        let (hybrid, lazy_documents) = observe(&stream, false, chunk);
                        assert_eq!(
                            hybrid,
                            eager,
                            "{:?} (a lazy prefix of {lazy_documents}, chunks of {chunk:?})",
                            String::from_utf8_lossy(&stream)
                        );
                        pairs += 1;
                        lazy_pairs += usize::from(lazy_documents > 0);
                    }
                }
            }
        }
    }
    assert!(pairs > 3000, "{pairs} two-fault streams");
    assert!(
        lazy_pairs > 500,
        "{lazy_pairs} two-fault streams kept a lazy prefix"
    );
    // A fault met by a later chunk is the eager reader's from the end of the last document the
    // chunks before it read (#5856): the sweep reached that many, with a clean end as well.
    let (chunks, late_faults) = LAZY_CHUNKS_SCANNED.with(std::cell::Cell::get);
    assert!(
        late_faults > 1000,
        "{late_faults} faults met by a later chunk"
    );
    assert!(chunks > late_faults + 1000, "{chunks} chunks scanned");
}

/// #5857: a stream of several files reads the same whether its documents are converted when
/// the program reads them or the whole stream is read first: every document and parse error
/// `input` pops, the `(at ...)` location after each (the file and its line, so a document
/// that begins in one file and ends in the next, an empty file and a file of white space are
/// all in play), and the end marker, through and past the end. The streams are the ones of
/// the single-file differential cut into two files at every byte, and into three. The pin
/// must be able to fail: it does with a source's line count started at the front of the
/// stream's text, with the end marker read from the first file, or with the seam left out of
/// the last file's marker.
#[test]
fn a_lazy_stream_of_several_files_reads_as_the_eager_route_does_5857() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docs: [&[u8]; 6] = [b"1", b"\"a\"", b"[1,2]", b"{\"a\":null}", b"true", b"-0.5"];
    let seps: [&[u8]; 4] = [b"\n", b" ", b"\r\n", b"\n\n"];
    let mut bases: Vec<Vec<u8>> = Vec::new();
    for (i, a) in docs.iter().enumerate() {
        for b in &docs[i..] {
            for sep in seps {
                for end in [&b""[..], b"\n"] {
                    bases.push([*a, sep, *b, end].concat());
                }
            }
        }
    }
    bases.push([docs[0], b"\n", docs[1], b"\n", docs[2], b"\n", docs[4]].concat());
    bases.push(b"[1,\n2]\n{\"a\":\n1}\n7".to_vec());
    let (mut checked, mut lazy_streams) = (0usize, 0usize);
    let mut compare = |files: &[&[u8]]| {
        let (eager, eager_lazy) = observe_inputs(dir.path(), files, true, None);
        assert_eq!(eager_lazy, 0, "the reference route is eager");
        let ((lazy, lazy_documents), handed_off) =
            noting_hand_off(|| observe_inputs(dir.path(), files, false, None));
        assert_reads_as_eager(
            &lazy,
            &eager,
            handed_off,
            format_args!("{files:?} (lazy documents {lazy_documents})"),
        );
        checked += 1;
        lazy_streams += usize::from(lazy_documents > 0);
    };
    for base in &bases {
        for at in 0..=base.len() {
            compare(&[&base[..at], &base[at..]]);
            // A third file between: empty, white space, or the rest cut again.
            compare(&[&base[..at], b"", &base[at..]]);
            compare(&[&base[..at], b"\n", &base[at..]]);
            for then in at..=base.len() {
                compare(&[&base[..at], &base[at..then], &base[then..]]);
            }
        }
    }
    // Streams the route turns down in one file read as the eager route reads them too.
    for fault in [&b"}"[..], b"x", b"007", b"\"unclosed", b"\xff"] {
        for base in bases.iter().step_by(7) {
            for at in 0..=base.len() {
                compare(&[fault, base]);
                compare(&[base, fault]);
                compare(&[&base[..at], fault, &base[at..]]);
            }
        }
    }
    assert!(checked > 5000, "{checked} streams");
    assert!(
        lazy_streams * 2 > checked,
        "{lazy_streams} of {checked} streams took the lazy route"
    );
}

/// #6450: the last of several files is scanned a chunk at a time, and reads as the eager route
/// reads the stream: every document and error `input` pops and the `(at ...)` marker after
/// each, through and past the end. The streams are #5857's, cut into two and three files, read
/// in chunks of one and three bytes, and with a fault cut into the last file at every byte,
/// which a later chunk meets; then a records stream after a one-line file, with faults past the
/// first chunks. The pin must be able to fail: it does with the last file's position in jq's
/// input taken as the stream's start.
#[test]
fn the_last_of_several_files_is_scanned_in_chunks_6450() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bases: [&[u8]; 6] = [
        b"1\n\"a\"\n[1,2]\ntrue",
        b"[1,\n2]\n{\"a\":\n1}\n7",
        b"{\"a\":null} -0.5\r\n\"b\"\n",
        b"1 2 3 4 5 6 7 8\n",
        b"\"x\"\n\n[[]]\n{}\n",
        b"  10\n20\n 30",
    ];
    LAZY_CHUNKS_SCANNED.with(|n| n.set((0, 0)));
    let mut checked = 0usize;
    let mut compare = |files: &[&[u8]], chunk: usize| {
        let (eager, _) = observe_inputs(dir.path(), files, true, None);
        let ((lazy, _), handed_off) =
            noting_hand_off(|| observe_inputs(dir.path(), files, false, Some(chunk)));
        assert_reads_as_eager(
            &lazy,
            &eager,
            handed_off,
            format_args!("{files:?} in chunks of {chunk}"),
        );
        checked += 1;
    };
    for base in bases {
        for at in 0..=base.len() {
            for chunk in [1, 3] {
                compare(&[&base[..at], &base[at..]], chunk);
                compare(&[b"0\n", &base[..at], &base[at..]], chunk);
            }
            for fault in [&b"}"[..], b"x", b"007", b"\"open"] {
                let last = [&base[..at], fault, &base[at..]].concat();
                compare(&[b"{\"first\":1}\n", &last], 3);
                compare(&[base, &last], 1);
            }
        }
    }
    assert!(checked > 1000, "{checked} streams");
    let (chunks, late_faults) = LAZY_CHUNKS_SCANNED.with(std::cell::Cell::get);
    assert!(
        late_faults > 100,
        "{late_faults} faults met by a later chunk"
    );
    assert!(chunks > late_faults + 1000, "{chunks} chunks scanned");

    // At the default budget: a records stream after a one-line file, clean or with a fault past
    // the first chunks, and ending in a bare token or white space.
    let records: String = (0..20_000)
        .map(|i| format!("{{\"id\":{i},\"s\":\"{}\"}}\n", "x".repeat(i % 40)))
        .collect();
    assert!(records.len() > 4 * LAZY_CHUNK_FIRST_BYTES, "several chunks");
    let cut = records.len() * 3 / 5;
    let cut = cut + records[cut..].find('\n').map_or(0, |n| n + 1);
    for last in [
        records.clone(),
        format!("{}x {}", &records[..cut], &records[cut..]),
        format!("{records}7"),
        format!("{records}\n\n "),
    ] {
        for first in [&b"{\"id\":-1}\n"[..], b"9"] {
            let files = [first, last.as_bytes()];
            let (eager, _) = observe_inputs(dir.path(), &files, true, None);
            let (lazy, _) = observe_inputs(dir.path(), &files, false, None);
            assert!(lazy == eager, "a records stream after {first:?}");
        }
    }
}

/// #6455: an earlier file of several is scanned a chunk at a time as the program reads it, and
/// reads as the eager route reads the stream: every document and error `input` pops and the
/// `(at ...)` marker after each, through and past the end. The streams are #6450's with the fault
/// cut into the first or a middle file at every byte, read in chunks of one and three bytes, and
/// a file that ends in a number or literal the next one goes on with; then a records stream with
/// a fault past the first chunks, or ending in a number, before a short last file. The pin must be
/// able to fail: it does with an earlier file's fault read as the end of the stream, with a
/// later file's position in jq's input taken as the stream's start, and with a number that ends
/// a file handed out before the next file goes on with it.
#[test]
fn an_earlier_file_is_scanned_in_chunks_6455() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bases: [&[u8]; 6] = [
        b"1\n\"a\"\n[1,2]\ntrue",
        b"[1,\n2]\n{\"a\":\n1}\n7",
        b"{\"a\":null} -0.5\r\n\"b\"\n",
        b"1 2 3 4 5 6 7 8\n",
        b"\"x\"\n\n[[]]\n{}\n",
        b"  10\n20\n 30",
    ];
    LAZY_CHUNKS_SCANNED.with(|n| n.set((0, 0)));
    let mut checked = 0usize;
    let mut compare = |files: &[&[u8]], chunk: Option<usize>| {
        let (eager, _) = observe_inputs(dir.path(), files, true, None);
        let ((lazy, _), handed_off) =
            noting_hand_off(|| observe_inputs(dir.path(), files, false, chunk));
        assert_reads_as_eager(
            &lazy,
            &eager,
            handed_off,
            format_args!("{files:?} in chunks of {chunk:?}"),
        );
        checked += 1;
    };
    for base in bases {
        for at in 0..=base.len() {
            for fault in [&b"}"[..], b"x", b"007", b"\"open", b"\n"] {
                let first = [&base[..at], fault, &base[at..]].concat();
                compare(&[&first, b"{\"last\":1}\n"], Some(3));
                compare(&[&first, base], Some(1));
                compare(&[b"0\n", &first, b"\n", base], Some(3));
            }
            // A number or literal at the end of a file goes on in the next one (#4305).
            compare(&[&base[..at], b"9", b"8 7\n"], Some(1));
            compare(
                &[&[&base[..at], b"\n5"].concat(), b"", b"  ", b"6\n"],
                Some(3),
            );
        }
    }
    let (_, late_faults) = LAZY_CHUNKS_SCANNED.with(std::cell::Cell::get);
    assert!(
        late_faults > 100,
        "{late_faults} faults met by a later chunk"
    );

    // At the default budget: a records stream with a fault past the first chunks, or ending in a
    // number, before a short last file.
    let records: String = (0..20_000)
        .map(|i| format!("{{\"id\":{i},\"s\":\"{}\"}}\n", "x".repeat(i % 40)))
        .collect();
    assert!(records.len() > 4 * LAZY_CHUNK_FIRST_BYTES, "several chunks");
    let cut = records.len() * 3 / 5;
    let cut = cut + records[cut..].find('\n').map_or(0, |n| n + 1);
    for first in [
        format!("{}x {}", &records[..cut], &records[cut..]),
        format!("{records}7"),
        format!("{records}\n\n "),
    ] {
        for last in [&b"{\"id\":-1}\n"[..], b"8", b""] {
            compare(&[first.as_bytes(), last], None);
        }
    }
    assert!(checked > 1000, "{checked} streams");
}

/// #6455: a program that stops early reads little of the first of several files, and none of the
/// rest: `first(inputs)` over a long file and a short one scans the first chunk of the long one
/// and nothing of the short one, where it used to scan the long one whole before the first
/// document. The pin must be able to fail: it does with every file but the last scanned up front.
#[test]
fn first_of_inputs_over_several_files_scans_one_chunk_6455() {
    use clap::Parser;

    let dir = tempfile::tempdir().expect("tempdir");
    let records: String = (0..60_000).map(|i| format!("{{\"id\":{i}}}\n")).collect();
    assert!(records.len() > 8 * LAZY_CHUNK_FIRST_BYTES, "several chunks");
    let long = dir.path().join("long.json");
    let short = dir.path().join("short.json");
    std::fs::write(&long, &records).unwrap();
    std::fs::write(&short, "{\"id\":-1}\n").unwrap();
    let cmd = JqCommand::try_parse_from([
        "jq",
        "-n",
        "first(inputs)",
        long.to_str().unwrap(),
        short.to_str().unwrap(),
    ])
    .unwrap();
    LAZY_BYTES_SCANNED.with(|n| n.set(0));
    let (mut open_failed, mut opened) = (false, Vec::new());
    let (inputs, locations, trailing, resumed) =
        get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
            .expect("no exit code")
            .expect("reads");
    seed_input_queue(false, inputs, &locations, trailing, resumed);
    assert!(matches!(jq::pop_input(), jq::InputPop::Document(_)));
    let scanned = LAZY_BYTES_SCANNED.with(std::cell::Cell::get);
    assert!(
        scanned < 2 * LAZY_CHUNK_FIRST_BYTES,
        "{scanned} bytes scanned for the first document"
    );
    // Drain the queue so the next test starts clean.
    while !matches!(jq::pop_input(), jq::InputPop::Exhausted) {}
}

/// Start `-n 'inputs'` over `file` as a run does and hand back how many bytes the start read, and
/// the counters of the chunk scan and of the first window; the queue is drained by the caller.
fn lone_start_of(file: &std::path::Path) -> usize {
    use clap::Parser;
    let cmd =
        JqCommand::try_parse_from(["jq", "-n", "first(inputs)", file.to_str().unwrap()]).unwrap();
    LONE_START_READ.with(|n| n.set(0));
    LAZY_BYTES_SCANNED.with(|n| n.set(0));
    LAZY_WINDOWS_ONTO_TEXT.with(|n| n.set((0, 0)));
    let (mut open_failed, mut opened) = (false, Vec::new());
    let (inputs, locations, trailing, resumed) =
        get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
            .expect("no exit code")
            .expect("reads");
    seed_input_queue(false, inputs, &locations, trailing, resumed);
    LONE_START_READ.with(std::cell::Cell::get)
}

/// #7264: a file longer than the front is read on 16 KiB before its first record is handed out,
/// not on the 256 KiB front, and its first chunk is 4 KiB, the next 8 KiB, the next 16 KiB: the
/// numbers are written out, so a start on 256 KiB or a first chunk of 64 KiB fails here, where the
/// answers of the run do not change with either.
#[test]
fn a_long_file_starts_on_16_kib_and_scans_4_8_16_kib_chunks_7264() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("long.ndjson");
    let record = |i: usize| {
        format!(
            "{{\"id\":{i},\"name\":\"user-{i:06}\",\"score\":{}}}\n",
            i % 97
        )
    };
    let stream: String = (0..20_000).map(record).collect();
    let doc = record(0).len();
    assert!(
        stream.len() > 2 * lazy_prefix_bytes(),
        "longer than the front"
    );
    std::fs::write(&file, &stream).unwrap();
    let read = lone_start_of(&file);
    assert_eq!(read, 16 * 1024, "bytes read before the first document");
    assert!(matches!(jq::pop_input(), jq::InputPop::Document(_)));
    let scanned = || LAZY_BYTES_SCANNED.with(std::cell::Cell::get);
    let first = scanned();
    assert!(
        (4096..4096 + doc).contains(&first),
        "the first chunk scanned {first} bytes"
    );
    // The documents of the first chunk, then each next chunk is the next power of two.
    let mut chunks = vec![first];
    let mut last = first;
    while chunks.len() < 3 {
        assert!(matches!(jq::pop_input(), jq::InputPop::Document(_)));
        if scanned() != last {
            chunks.push(scanned() - last);
            last = scanned();
        }
    }
    for (chunk, want) in chunks.iter().zip([4096, 8192, 16_384]) {
        assert!(
            (want..want + doc).contains(chunk),
            "chunks scanned so far: {chunks:?}"
        );
    }
    while !matches!(jq::pop_input(), jq::InputPop::Exhausted) {}
}

/// #7264: when the first chunk does not fit in the 16 KiB start (documents of 20 KB), the start
/// reads on to the 256 KiB front as it did before, and the stream still goes lazy.
#[test]
fn a_long_file_of_big_documents_reads_on_to_the_front_7264() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("big.ndjson");
    let stream: String = (0..40)
        .map(|i| format!("{{\"id\":{i},\"pad\":\"{}\"}}\n", "x".repeat(20_000)))
        .collect();
    std::fs::write(&file, &stream).unwrap();
    assert_eq!(lone_start_of(&file), lazy_prefix_bytes());
    assert!(matches!(jq::pop_input(), jq::InputPop::Document(_)));
    while !matches!(jq::pop_input(), jq::InputPop::Exhausted) {}
}

/// #7264: the first window after a short start is read onto the text's own buffer, once, and every
/// document of the stream comes out. (The guard on `Rc::strong_count` in `read_lazy_window` is
/// unreachable by construction: nothing but `LazyJsonInputs` holds the text's `Rc`, and its
/// documents are converted out of it, not kept pointing into it; no test can build a second holder.)
#[test]
fn the_first_window_after_a_short_start_is_read_onto_the_text_7264() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("long.ndjson");
    let stream: String = (0..20_000)
        .map(|i| format!("{{\"id\":{i},\"name\":\"user-{i:06}\"}}\n"))
        .collect();
    std::fs::write(&file, &stream).unwrap();
    lone_start_of(&file);
    let mut count = 0;
    while let jq::InputPop::Document(_) = jq::pop_input() {
        count += 1;
    }
    assert_eq!(count, 20_000);
    assert_eq!(LAZY_WINDOWS_ONTO_TEXT.with(std::cell::Cell::get), (1, 0));
}

/// #6725: `--seq --stream` and `--seq --stream-errors` read through the queue now, so the
/// in-memory route's tests of where a first value ends no longer reach `--seq` through a
/// run. The predicates keep their contract: a `--seq` record is complete once the next record
/// separator is in the file, and a `--stream-errors` run with no failure reached places none.
#[test]
fn first_value_predicates_keep_their_seq_contract_6725() {
    use clap::Parser;

    let parse = |argv: &[&str]| JqCommand::try_parse_from(argv.iter().copied()).unwrap();
    let seq = parse(&["jq", "--seq", "--stream", "."]);
    let closed = b"\x1e[1,2]\n\x1e3\n".to_vec();
    let open = b"\x1e[1,2".to_vec();
    for (raw, complete) in [(&closed, true), (&open, false), (&Vec::new(), false)] {
        assert_eq!(first_value_completes_in(raw, &seq), complete, "{raw:?}");
        assert_eq!(
            first_value_completes_at(&[Vec::new(), raw.clone()], 1, &seq),
            complete,
            "{raw:?} after an empty file"
        );
    }
    let events = parse(&["jq", "--stream-errors", "."]);
    assert!(!stream_errors_main_loop_places_failures(
        &events,
        &[],
        std::slice::from_ref(&closed)
    ));
    // A `--seq` stream places its own failures, whatever the files hold.
    let failure = InputFileOpenError::new(std::path::Path::new("gone"), "x".into());
    let raws = [closed, Vec::new()];
    let seq_events = parse(&["jq", "--seq", "--stream-errors", "."]);
    assert!(!stream_errors_main_loop_places_failures(
        &seq_events,
        &[(1, failure)],
        &raws
    ));
}

/// #6437: a `-R` program that reads no `input` gets its lines from the producer `input` reads
/// them through, each made a string when the main loop gets to it, and no string up front; the
/// end of the stream is not read for it. `--stream` keeps its route. The pin must be able to
/// fail: it does with the producer kept to programs that read `input`.
#[test]
fn raw_input_lines_wait_for_the_main_loop_6437() {
    use clap::Parser;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("lines.txt");
    std::fs::write(&path, "a\nb\nc").unwrap();
    let path = path.to_string_lossy().into_owned();
    let read = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        let (mut open_failed, mut opened) = (false, Vec::new());
        let (inputs, locations, trailing, resumed) =
            get_inputs(&cmd, false, false, &mut open_failed, &mut opened)
                .expect("no exit code")
                .expect("reads");
        assert!(trailing.is_none() && resumed.is_empty());
        let lines = LAZY_RAW_INPUTS.with(|slot| slot.borrow_mut().take());
        (inputs, locations, lines)
    };
    let (inputs, locations, lines) = read(&["jq", "-R", ".", &path]);
    assert_eq!(inputs, Vec::<OwnedValue>::new());
    assert!(locations.per_value().is_empty());
    assert_eq!(locations.eof_tail, None);
    assert_eq!(lines, Some(vec![(0, "a\nb\nc".to_string())]));
    // The producer places each line as the eager route does: line 1, 2, and the last, which has
    // no newline, on the file's last line.
    let mut producer = lazy_raw_producer(lines.unwrap(), None);
    let placed: Vec<(String, u32, u64)> = std::iter::from_fn(|| match producer() {
        jq::ProducedInput::Document(OwnedValue::String(text), tag, line) => {
            Some((text.to_string(), tag, line))
        }
        _ => None,
    })
    .collect();
    assert_eq!(
        placed,
        [
            ("a".to_string(), 0, 1),
            ("b".to_string(), 0, 2),
            ("c".to_string(), 0, 2)
        ]
    );
    let (inputs, _, lines) = read(&["jq", "-R", "--stream", ".", &path]);
    assert_eq!(inputs.len(), 3, "`--stream` reads its lines up front");
    assert!(lines.is_none());
}

/// #5857: [`lazy_json_sources`] takes a stream of several files whose last holds no document, with
/// the end of the stream its newlines, and turns down one that holds no document at all, one with
/// a file that is not clean, and one that begins with a BOM.
#[test]
fn lazy_json_sources_ends_a_stream_on_a_last_file_with_no_document_5857() {
    let files = |texts: &[&str]| -> Vec<(Option<usize>, String)> {
        texts
            .iter()
            .enumerate()
            .map(|(index, text)| (Some(index), (*text).to_string()))
            .collect()
    };
    let sources = |texts: &[&str]| match lazy_json_sources(&files(texts), None) {
        SeveralStart::Lazy(tail, found) => Some((tail, found)),
        SeveralStart::Stitch | SeveralStart::Eager => None,
    };
    let (tail, found) = sources(&["1\n2\n", "  \n\n"]).expect("the first file has documents");
    assert_eq!(
        tail,
        EofTail {
            newlines: 2,
            unknown: false
        }
    );
    assert_eq!(
        found
            .iter()
            .map(|(spans, _)| spans.len())
            .collect::<Vec<_>>(),
        [2, 0]
    );
    // A last file with a document ends on it, as a single file does.
    let (tail, _) = sources(&["\n", "1\n2"]).expect("clean");
    assert_eq!(
        tail,
        EofTail {
            newlines: 1,
            unknown: true
        }
    );
    // No document anywhere, a first file that is not clean or starts with a BOM, and one that
    // ends in a number the next file's first byte may go on with (#4305).
    assert!(sources(&["", "  ", "\n"]).is_none());
    assert!(sources(&["}\n", "1\n"]).is_none());
    assert!(sources(&["\u{feff}2\n", "1\n"]).is_none());
    assert!(sources(&["1\n2", "3\n"]).is_none());
    // #6455: a later file is scanned when the producer gets to it, so its fault or BOM is not
    // met here, and the end of the stream waits for that scan.
    for later in ["}\n", "\u{feff}2\n", "3\n"] {
        let (tail, found) = sources(&["1\n", later]).expect("the first file starts clean");
        assert_eq!(
            tail,
            EofTail {
                newlines: 0,
                unknown: true
            }
        );
        assert_eq!(found, [(vec![(0, 1)], None), (Vec::new(), Some((0, 0)))]);
    }
}

/// #5856: a fault met by a chunk after the first, in a stream the default chunks cover several
/// of, reads as the eager route reads it: every document and error and the `(at ...)` marker
/// after each pop, through and past the end. The fault sits in the first, a middle and the last
/// chunk, and past the last document.
#[test]
fn a_fault_met_by_a_late_chunk_reads_as_the_eager_route_does_5856() {
    let dir = tempfile::tempdir().expect("tempdir");
    let records: String = (0..20_000)
        .map(|i| format!("{{\"id\":{i},\"s\":\"{}\"}}\n", "x".repeat(i % 40)))
        .collect();
    assert!(records.len() > 4 * LAZY_CHUNK_FIRST_BYTES, "several chunks");
    let at = |fraction: usize| {
        let cut = records.len() * fraction / 100;
        cut + records[cut..].find('\n').map_or(0, |n| n + 1)
    };
    LAZY_CHUNKS_SCANNED.with(|n| n.set((0, 0)));
    for (name, cuts) in [
        ("one fault", vec![(at(2), "}")]),
        ("a fault past the first chunks", vec![(at(30), "x ")]),
        ("a fault in the last chunk", vec![(at(97), "}")]),
        ("a bare token the fault takes", vec![(at(50), "7}")]),
        ("two faults", vec![(at(40), "]"), (at(80), "nan")]),
    ] {
        let mut stream = records.clone();
        for &(cut, fault) in cuts.iter().rev() {
            stream.insert_str(cut, fault);
        }
        let (eager, _) = observe_inputs(dir.path(), &[stream.as_bytes()], true, None);
        let (hybrid, _) = observe_inputs(dir.path(), &[stream.as_bytes()], false, None);
        assert!(
            hybrid == eager,
            "{name}: the chunked route reads another stream than the eager one"
        );
    }
    let (chunks, faults) = LAZY_CHUNKS_SCANNED.with(std::cell::Cell::get);
    assert!(
        faults >= 4,
        "{faults} faults of {chunks} chunks met after the first"
    );
    // A clean stream ends where the eager route ends it, with a bare token last or not.
    for tail in ["", "1", "1\n", "\"a\"", "\n\n"] {
        let stream = format!("{records}{tail}");
        let (eager, _) = observe_inputs(dir.path(), &[stream.as_bytes()], true, None);
        let (hybrid, _) = observe_inputs(dir.path(), &[stream.as_bytes()], false, None);
        assert!(hybrid == eager, "a clean stream ending in {tail:?}");
    }
}

/// #5856: the chunks of a clean stream hold the documents of the scan of the whole of it, and
/// end it where it ends, whatever their size.
#[test]
fn the_chunks_of_a_stream_are_its_scan_5856() {
    for stream in batched_streams_5854() {
        let whole = lazy_json_spans(&stream).expect("a clean stream the lazy route admits");
        for budget in [1, 7, 64, 1000, usize::MAX] {
            let (mut spans, mut from) = (Vec::new(), 0);
            loop {
                let chunk = lazy_json_scan_chunk(&stream, from, budget);
                assert_ne!(
                    chunk.end,
                    ChunkEnd::Fault,
                    "{stream:?} in chunks of {budget}"
                );
                spans.extend(chunk.spans);
                if chunk.end == ChunkEnd::Done {
                    break;
                }
                from = spans.last().map_or(0, |&(_, end)| end);
            }
            assert_eq!(spans, whole, "{stream:?} in chunks of {budget}");
        }
    }
}

/// #5856: the splitter the chunked scan stops with is the splitter, without the stop: the two
/// are separate loops (the shared one is the hot path of every JSON read), so this holds them
/// to each other, over clean streams and over every shape that makes the splitter give up.
#[test]
fn the_chunk_splitter_without_a_stop_is_the_splitter_5856() {
    let mut streams = batched_streams_5854();
    streams.extend(
        [
            "",
            " ",
            "1",
            "1 2 3}",
            "23null",
            "[1]2",
            "1[2]",
            "\"a\"2",
            "x",
            "[1,",
            "{\"a\"",
            "\"unclosed",
            "tru",
            "true false null",
            "nan -Infinity",
            "-e5 1",
            "1e",
            ".5 .",
            "}",
            "\u{c}1",
            "1\u{c}",
            "[1]\n\n\t\r\n[2]  ",
            "0x",
            "007",
            "1 2\u{0}",
        ]
        .map(String::from),
    );
    for stream in &streams {
        let bytes = stream.as_bytes();
        let (spans, error) = split_json_values(bytes);
        assert_eq!(
            split_json_values_until(bytes, 0, usize::MAX),
            (spans.clone(), error, false),
            "{stream:?}"
        );
        // Stopped early, the documents are a prefix of the whole, and what it stops before is
        // read from where it left off.
        for stop_at in [1, 5, 40] {
            let (head, head_error, stopped) = split_json_values_until(bytes, 0, stop_at);
            assert_eq!(head, spans[..head.len()], "{stream:?} stopped at {stop_at}");
            if stopped {
                let from = head.last().map_or(0, |&(_, end)| end);
                let (rest, rest_error, _) = split_json_values_until(bytes, from, usize::MAX);
                assert_eq!(head_error, None);
                assert_eq!(
                    [head.as_slice(), rest.as_slice()].concat(),
                    spans,
                    "{stream:?} resumed after stopping at {stop_at}"
                );
                assert_eq!(rest_error, error, "{stream:?}");
            }
        }
    }
}

/// #5857: `-R` reads the same whether each line becomes a string when the program reads it
/// or all of them up front: every line `input` pops, the `(at ...)` location after each (the
/// file and its line, with a line that one file leaves open and the next finishes, an empty
/// file, a file with no final newline, an invalid UTF-8 byte), and the end marker, through and
/// past the end. Every third stream of four pieces is cut into two files at every byte, and
/// into three at every other pair of bytes. The pin must be able to fail: it does with the line
/// number carried from one file to the next, or with the final line numbered from the first
/// file.
#[test]
fn a_lazy_raw_stream_reads_as_the_eager_route_does_5857() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pieces: [&[u8]; 7] = [b"a", b"", b"bc", b"\n", b"\r\n", b"\xc3\xa9", b"\xff"];
    let mut bases: Vec<Vec<u8>> = Vec::new();
    for a in pieces {
        for b in pieces {
            for c in pieces {
                for d in pieces {
                    bases.push([a, b, c, d].concat());
                }
            }
        }
    }
    let (mut checked, mut lazy_streams) = (0usize, 0usize);
    let mut compare = |files: &[&[u8]]| {
        let (eager, eager_lazy) = observe_inputs_with(dir.path(), files, &["-R"], true, None);
        assert_eq!(eager_lazy, 0, "the reference route is eager");
        let (lazy, lazy_files) = observe_inputs_with(dir.path(), files, &["-R"], false, None);
        assert_eq!(lazy, eager, "{files:?}");
        checked += 1;
        lazy_streams += usize::from(lazy_files > 0);
    };
    for base in bases.iter().step_by(3) {
        compare(&[base]);
        for at in 0..=base.len() {
            compare(&[&base[..at], &base[at..]]);
            compare(&[&base[..at], b"", &base[at..]]);
            for then in (at..=base.len()).step_by(2) {
                compare(&[&base[..at], &base[at..then], &base[then..]]);
            }
        }
    }
    assert!(checked > 10000, "{checked} streams");
    assert_eq!(
        lazy_streams, checked,
        "every `-R` stream takes the lazy route"
    );
}

/// #7023: `-R` over a lone regular file read a window at a time hands out what one read whole
/// does: every line `input` pops, the `(at ...)` location after each, and the end marker through
/// and past it, for streams with empty lines, CRLF, a byte that is not UTF-8 and a last line with
/// no line break, at every window length. The pin can fail: it does with a window that ends
/// inside a line, with a line number restarted by a window, and with the end of the stream read
/// off the last window's text and not the file's.
#[test]
fn raw_lines_read_in_windows_read_as_one_read_whole_7023() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pieces: [&[u8]; 8] = [
        b"a",
        b"",
        b"bc",
        b"\n",
        b"\r\n",
        b"\xc3\xa9",
        b"\xff",
        b"\n\n",
    ];
    let mut streams: Vec<Vec<u8>> = Vec::new();
    for a in pieces {
        for b in pieces {
            for c in pieces {
                streams.push([a, b, c, b"\nlast"].concat());
                streams.push([a, b, c, b"\n"].concat());
                streams.push([a, b, c].concat());
            }
        }
    }
    let mut windowed_runs = 0;
    for stream in &streams {
        let (whole, _) = observe_inputs_with(dir.path(), &[stream], &["-R"], false, None);
        for window in [1, 2, 3, 5, 64] {
            LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(Some(0)));
            LAZY_WINDOW_OVERRIDE.with(|c| c.set(Some(window)));
            let (windowed, files) =
                observe_inputs_with(dir.path(), &[stream], &["-R"], false, None);
            LAZY_RAW_MIN_OVERRIDE.with(|c| c.set(None));
            LAZY_WINDOW_OVERRIDE.with(|c| c.set(None));
            assert_eq!(windowed, whole, "window {window} of {stream:?}");
            windowed_runs += usize::from(files > 0);
        }
    }
    assert!(
        windowed_runs > 5 * streams.len() / 2,
        "{windowed_runs} runs"
    );
}

/// [`lazy_json_scan`]'s spans for a stream it reads whole.
fn lazy_json_spans(raw: &str) -> Option<Vec<(usize, usize)>> {
    let scan = lazy_json_scan(raw);
    scan.clean.then_some(scan.spans)
}

/// [`lazy_json_producer_then`] for a stream with nothing after its lazy documents.
fn lazy_json_producer(lazy: LazyJsonInputs, exhausted: Option<(u32, u64)>) -> jq::InputProducer {
    lazy_json_producer_then(
        std::collections::VecDeque::from([lazy]),
        Box::new(std::iter::empty()),
        exhausted,
    )
}

/// #5853: the tail a malformed stream hands out after its lazy start is in the order the queue
/// gives the same documents and parse errors seeded together: each error ahead of the document
/// its "documents before it" count names, the trailing error last. The two are separate
/// implementations of one rule, so this holds them to each other.
#[test]
fn the_lazy_tail_reads_in_the_order_the_queue_gives_5853() {
    fn drain() -> Vec<String> {
        let mut out = Vec::new();
        loop {
            match jq::pop_input() {
                jq::InputPop::Document(value) => out.push(format!("doc {}", value.to_json())),
                jq::InputPop::ParseError(error) => out.push(format!("err {}", error.message)),
                jq::InputPop::Exhausted => return out,
            }
        }
    }
    let fault = |name: &str| TrailingParseError {
        error: EvalError::new(name.to_string()),
        source: 0,
        line: 7,
        seq_warning: false,
        as_parse_error: false,
    };
    for documents in 0..=3usize {
        for resumed_at in [
            vec![],
            vec![0],
            vec![1],
            vec![documents],
            vec![0, 0],
            vec![0, documents],
            vec![1, 2, 2],
        ] {
            if resumed_at.iter().any(|&before| before > documents) {
                continue;
            }
            for trailing in [false, true] {
                let values =
                    || -> Vec<OwnedValue> { (0..documents as i64).map(OwnedValue::Int).collect() };
                let resumed = || -> Vec<(usize, TrailingParseError)> {
                    resumed_at
                        .iter()
                        .enumerate()
                        .map(|(i, &before)| (before, fault(&format!("fault{i}"))))
                        .collect()
                };
                let trailing_error = || trailing.then(|| fault("trailing"));

                // Seeded together, as the eager route does.
                let queue: Vec<(OwnedValue, u32, u32)> =
                    values().into_iter().map(|v| (v, 0, 1)).collect();
                let errors = resumed()
                    .into_iter()
                    .chain(trailing_error().map(|t| (documents, t)))
                    .map(|(before, t)| (before, EvalError::new(t.error.message), (0, 7)))
                    .collect();
                jq::seed_remaining_inputs_with_errors(queue, None, errors);
                let eager = drain();

                // Handed out by the producer after its (here empty) lazy start.
                let mut locations = InputLocations::new(Vec::new());
                for _ in 0..documents {
                    locations.push(0, 1);
                }
                let tail = lazy_tail_items(values(), &locations, trailing_error(), resumed());
                jq::seed_remaining_inputs_from(lazy_json_producer_then(
                    std::collections::VecDeque::from([LazyJsonInputs {
                        text: std::rc::Rc::new(String::new()),
                        spans: Vec::new(),
                        source: 0,
                        seam: Seam::NONE,
                        more: None,
                        file_start: StreamOrigin::ALONE.file,
                        ends_stream: false,
                        stitched: false,
                        dropped: DroppedText::default(),
                        lossy: None,
                    }]),
                    Box::new(tail),
                    None,
                ));
                assert_eq!(
                    drain(),
                    eager,
                    "{documents} documents, faults before {resumed_at:?}, trailing {trailing}"
                );
            }
        }
    }
}

/// The streams the batching pins below read: every shape a document converts differently by.
fn batched_streams_5854() -> Vec<String> {
    let mut streams = vec![
        // Number literals jq keeps as written (#2936), and the extremes around them.
        "1.000 1E2 -0 -0.0 1e1000 100000000000000000000 0.1 1 2 3\n".to_string(),
        // Duplicate keys, an empty container, and a key that needs unescaping.
        "{\"a\":1,\"a\":2,\"b\":{}} [] {\"\\u0041\":[1,[2,[3]]]}\n".to_string(),
        // A lone low surrogate (U+FFFD; a lone high one is a fault jq's parser stops on and
        // the lazy route leaves to the eager one, #7758) and an escaped pair, a long string
        // and a multi-byte character.
        "\"\\udc00\" \"\\ud83d\\ude00\" \"é𝄞\" \"x\"\n".to_string(),
        // Bare tokens and strings around containers: the roots of the batch's index.
        "null true false \"s\" 0 [null] {\"k\":null} \"t\"\n".to_string(),
        // Blank lines, CRLF and indentation between documents.
        "  {\"a\": 1}\r\n\r\n\n\t[1, 2,\n 3]\r\n".to_string(),
    ];
    // Many small records, so the batches have boundaries inside the stream.
    streams.push(
        (0..400)
            .map(|i| {
                format!(
                    "{{\"id\":{i},\"s\":\"v{i}\",\"n\":{}.5,\"a\":[{i},null]}}\n",
                    i * 7
                )
            })
            .collect(),
    );
    streams.push((0..300).map(|i| format!("{i} ")).collect());
    // No separator between documents: a container beside a token, adjacent strings.
    streams.push("[1]2 1[2] \"a\"\"b\" {}{} \"a\"1\"b\" [][]{}\n".to_string());
    streams.push(
        (0..200)
            .map(|i| format!("[{i}]{i}\"s\""))
            .collect::<String>()
            + "\n",
    );
    streams
}

/// #5854: a document read through its batch's index is the value an index of its own gives
/// it, whichever documents the batch holds and wherever its boundaries fall.
#[test]
fn a_batched_document_equals_the_one_converted_alone_5854() {
    for stream in batched_streams_5854() {
        let spans = lazy_json_spans(&stream).expect("a clean stream the lazy route admits");
        let bytes = stream.as_bytes();
        // 1 is a batch of one document (no index of its own); the others cut the stream
        // at different places, down to one big batch.
        for max_bytes in [1, 8, 17, 64, 255, 4096, LAZY_BATCH_MAX_BYTES] {
            let mut next = 0;
            let mut batched = 0;
            while next < spans.len() {
                let batch = LazyBatch::build(bytes, &spans, next, max_bytes);
                assert!(batch.end > next, "a batch holds at least one document");
                let touching = spans[next..batch.end].windows(2).any(|w| w[0].1 == w[1].0);
                assert_eq!(
                    batch.indexed.is_some(),
                    batch.end - next >= 2 && !touching,
                    "{stream:?} at {next} in a batch of {max_bytes} bytes: a run of several \
                         separated documents has an index of its own"
                );
                for at in next..batch.end {
                    let (start, end) = spans[at];
                    let alone = stream_document_validated(&bytes[start..end], None, &[], 0);
                    match batch.document(bytes, &spans, at) {
                        Some(together) => {
                            batched += 1;
                            // The result, an error included: a lone surrogate fails alike.
                            assert_eq!(
                                format!("{together:?}"),
                                format!("{alone:?}"),
                                "document {at} of {stream:?} in a batch of {max_bytes} bytes"
                            );
                        }
                        None => {
                            assert!(
                                batch.end == next + 1
                                    || spans[next..batch.end].windows(2).any(|w| w[0].1 == w[1].0),
                                "only a lone document, or touching ones, have no index"
                            );
                        }
                    }
                }
                next = batch.end;
            }
            if max_bytes >= 4096 && !spans.windows(2).any(|w| w[0].1 == w[1].0) {
                assert_eq!(
                    batched,
                    spans.len(),
                    "{stream:?} is read through its batches"
                );
            }
        }
    }
}

/// #5854: a batch covers no more text than its limit past the first document, and a stream
/// is covered by consecutive batches with no gap and no overlap.
#[test]
fn batches_cover_a_stream_in_order_within_their_limit_5854() {
    let stream: String = (0..100).map(|i| format!("{{\"id\":{i}}}\n")).collect();
    let spans = lazy_json_spans(&stream).expect("clean");
    let limit = 200;
    let mut next = 0;
    let mut ends = Vec::new();
    while next < spans.len() {
        let batch = LazyBatch::build(stream.as_bytes(), &spans, next, limit);
        assert_eq!(batch.first, next);
        assert!(spans[batch.end - 1].1 - spans[next].0 <= limit || batch.end == next + 1);
        ends.push(batch.end);
        next = batch.end;
    }
    assert_eq!(*ends.last().unwrap(), spans.len());
    assert!(ends.len() > 1 && ends.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn primary_batch_verifies_alignment_and_depth() {
    // Normal separated NDJSON stream: primary batch produces aligned root cursors.
    let stream: String = (0..50)
        .map(|i| format!("{{\"id\":{i},\"name\":\"user_{i}\"}}\n"))
        .collect();
    let spans = lazy_json_spans(&stream).expect("clean");
    let bytes = stream.as_bytes();
    let batch = LazyBatch::build_primary(bytes, &spans, 0, LAZY_BATCH_MAX_BYTES);
    assert_eq!(batch.end, spans.len());
    assert!(batch.indexed.is_some());
    for (i, &(start, end)) in spans.iter().enumerate() {
        let cursor = batch.root_cursor(bytes, i).expect("batched cursor");
        let single = JsonIndex::build(&bytes[start..end]);
        let batched_val = jq::eval_generic::to_owned_cursor::<jq::JqSemantics, _>(&cursor).unwrap();
        let single_val = jq::eval_generic::to_owned_cursor::<jq::JqSemantics, _>(
            &single.root(&bytes[start..end]),
        )
        .unwrap();
        assert_eq!(batched_val.to_json(), single_val.to_json());
    }

    // Batch containing a document past jq's parse-depth ceiling (even after earlier
    // scalar documents like `1 2 [[[...]]] 3`, #7470) declines batching so per-document
    // `jq_input_depth_fault` reports the exact position.
    let deep = format!("1 2 {}{} 3", "[".repeat(300), "]".repeat(300));
    let deep_bytes = deep.as_bytes();
    let deep_spans = vec![(0, 1), (2, 3), (4, 4 + 600), (605, 606)];
    let deep_batch = LazyBatch::build_primary(deep_bytes, &deep_spans, 0, LAZY_BATCH_MAX_BYTES);
    assert!(deep_batch.indexed.is_none());
    assert!(deep_batch.root_cursor(deep_bytes, 0).is_none());
}

/// #5854: the producer's documents, lines and end are the same with batches as without,
/// across the batch sizes its growth passes through (the test's stream is far past the
/// first batch's).
#[test]
fn the_producer_reads_a_batched_stream_as_it_read_one_document_at_a_time_5854() {
    let stream: String = (0..3000)
        .map(|i| format!("{{\"id\":{i},\"s\":\"{}\"}}\n", "x".repeat(i % 50)))
        .collect();
    let spans = lazy_json_spans(&stream).expect("clean");
    assert!(
        spans.last().unwrap().1 > 2 * LAZY_BATCH_FIRST_BYTES,
        "the stream outgrows the first batch"
    );
    let text = std::rc::Rc::new(stream.clone());
    let mut producer = lazy_json_producer(
        LazyJsonInputs {
            text,
            spans: spans.clone(),
            source: 0,
            seam: Seam::NONE,
            more: None,
            file_start: StreamOrigin::ALONE.file,
            ends_stream: false,
            stitched: false,
            dropped: DroppedText::default(),
            lossy: None,
        },
        None,
    );
    for (i, &(start, end)) in spans.iter().enumerate() {
        let alone = stream_document_validated(&stream.as_bytes()[start..end], None, &[], 0)
            .expect("converts");
        match producer() {
            jq::ProducedInput::Document(value, _, line) => {
                assert_eq!(value, alone, "document {i}");
                assert_eq!(line as usize, i + 1, "document {i}'s line");
            }
            _ => panic!("document {i} is a converted value"),
        }
    }
    assert!(matches!(producer(), jq::ProducedInput::End(None)));
}

/// #6110: the producer reads a stream that mixes documents the one-pass reader takes with ones
/// it declines (a leniency, a repeated key, a lone surrogate, deep nesting) as it read each
/// document alone, whatever the batches around a declined one cover.
#[test]
fn the_producer_reads_plain_and_declined_documents_alike_6110() {
    let deep = format!("{}{}", "[".repeat(80), "]".repeat(80));
    let odd = [
        "007".to_string(),
        "{\"a\":1,\"a\":2}".to_string(),
        "\"\\udc00x\"".to_string(),
        "1e999".to_string(),
        deep,
    ];
    // Only what the lazy route admits as a document of a clean stream.
    let odd: Vec<String> = odd
        .into_iter()
        .filter(|doc| lazy_json_spans(&format!("{doc}\n")).is_some())
        .collect();
    assert!(odd.len() >= 3, "the lazy route admits {odd:?}");
    let mut stream = String::new();
    for i in 0..1500 {
        if i % 97 == 5 {
            stream.push_str(&odd[(i / 97) % odd.len()]);
        } else {
            stream.push_str(&format!(
                "{{\"id\":{i},\"s\":\"{}\",\"n\":{i}.50}}",
                "x".repeat(i % 40)
            ));
        }
        stream.push('\n');
    }
    let spans = lazy_json_spans(&stream).expect("a clean stream the lazy route admits");
    assert!(spans.last().unwrap().1 > 2 * LAZY_BATCH_FIRST_BYTES);
    let mut producer = lazy_json_producer(
        LazyJsonInputs {
            text: std::rc::Rc::new(stream.clone()),
            spans: spans.clone(),
            source: 0,
            seam: Seam::NONE,
            more: None,
            file_start: StreamOrigin::ALONE.file,
            ends_stream: false,
            stitched: false,
            dropped: DroppedText::default(),
            lossy: None,
        },
        None,
    );
    for (i, &(start, end)) in spans.iter().enumerate() {
        let alone = stream_document_validated(&stream.as_bytes()[start..end], None, &[], 0);
        match (producer(), alone) {
            (jq::ProducedInput::Document(value, _, line), Ok(alone)) => {
                assert_eq!(value, alone, "document {i}");
                assert_eq!(value.to_json(), alone.to_json(), "document {i}");
                assert_eq!(line as usize, i + 1, "document {i}'s line");
            }
            (_, alone) => panic!("document {i} is a converted value, alone: {alone:?}"),
        }
    }
    assert!(matches!(producer(), jq::ProducedInput::End(None)));
}

/// #5661: the lazy route's end of stream, read off its spans, is the one the strict scan of
/// [`EofTail::of`] finds, over every shape #4303 turns on: a last line of 4093 to 4096 bytes
/// ending in a bare token or a container, trailing blank lines, CRLF, no trailing newline,
/// an empty last line and bare tokens only. The pin must be able to fail: it does, with
/// `of_clean_source` comparing with `>` or counting a container as complete at its end.
#[test]
fn of_clean_source_agrees_with_the_strict_scan_5661() {
    let mut streams: Vec<String> = Vec::new();
    for last_len in [1usize, 4093, 4094, 4095, 4096, 8190, 8191] {
        for last in ["1", "[1]", "\"s\"", "true", "{\"a\":1}"] {
            let pad = " ".repeat(last_len.saturating_sub(last.len()));
            for lead in ["", "2\n", "[3]\r\n"] {
                for tail in ["", "\n", "\n\n", "\r\n", " ", "\n "] {
                    streams.push(format!("{lead}{pad}{last}{tail}"));
                    streams.push(format!("{lead}{last}{pad}{tail}"));
                }
            }
        }
    }
    streams.extend(["1 2 3", "1\n2\n3", "null", "\n\n1\n\n"].map(String::from));
    let mut checked = 0;
    for text in &streams {
        let spans = lazy_json_spans(text).expect("a clean stream");
        let bytes = text.as_bytes();
        assert_eq!(
            EofTail::of_clean_source(bytes, &spans, 0),
            EofTail::of(&[bytes], false, &[], false),
            "{:?}",
            text.get(text.len().saturating_sub(12)..).unwrap_or(text)
        );
        checked += 1;
    }
    assert!(checked > 600);
}

/// #5661: `-n` over one clean plain-JSON file leaves its documents unconverted for the queue,
/// as does a program without `-n` that reads inputs (#5855), and every other shape still
/// reads them up front. The pin must be able to fail: it does,
/// with `lazy_json_scan` made to answer none.
#[test]
fn get_inputs_defers_a_clean_stream_under_null_input_5661() {
    use clap::Parser;

    let dir = tempfile::tempdir().expect("tempdir");
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    };
    let read = |argv: &[&str]| {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        let (mut open_failed, mut opened) = (false, Vec::new());
        let (inputs, locations, trailing, resumed) =
            get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
                .expect("no exit code")
                .expect("reads");
        let lazy = LAZY_JSON_INPUTS.with(|slot| slot.borrow_mut().take());
        (
            inputs,
            (locations.per_value().to_vec(), locations.eof_tail),
            trailing.is_some(),
            resumed.len(),
            lazy,
        )
    };
    let clean = write("clean.json", "1\n{\"a\":2}\n[3]\n");
    let (inputs, (lines, tail), trailing, resumed, lazy) = read(&["jq", "-n", "inputs", &clean]);
    assert_eq!(inputs, Vec::<OwnedValue>::new());
    // No line table up front: each document's line is counted when it is read.
    assert_eq!(lines, Vec::new());
    assert_eq!(
        tail,
        Some(EofTail {
            newlines: 3,
            unknown: false
        })
    );
    assert!(!trailing && resumed == 0);
    let lazy = lazy.expect("deferred");
    assert_eq!(lazy[0].spans, vec![(0, 1), (2, 9), (10, 13)]);
    // A stream the route turns down still gets the end the strict scan finds.
    let bare_end = write("bare_end.json", "1\n2\n007");
    let (_, (_, tail), ..) = read(&["jq", "-n", "inputs", &bare_end]);
    let scanned = EofTail::of(&[b"1\n2\n007".as_slice()], false, &[], false);
    assert_eq!(tail, Some(scanned));
    // So does one that is not UTF-8, from its bytes as read.
    let path = dir.path().join("latin1.json");
    std::fs::write(&path, b"\"\xe9\"\n1").unwrap();
    let latin1 = path.to_string_lossy().into_owned();
    let (inputs, (_, tail), ..) = read(&["jq", "-n", "inputs", &latin1]);
    assert!(inputs.is_empty(), "the substituted text is still clean");
    let scanned = EofTail::of(&[b"\"\xe9\"\n1".as_slice()], false, &[], false);
    assert_eq!(tail, Some(scanned));
    // Without `-n` the driver loop pops from the same queue, so a clean stream is deferred
    // there too (#5855).
    STRICT_EOF_SCANS.with(|n| n.set(0));
    let (inputs, (lines, tail), _, _, lazy) = read(&["jq", "inputs", &clean]);
    assert_eq!(
        STRICT_EOF_SCANS.with(std::cell::Cell::get),
        0,
        "a clean stream the route takes is never scanned whole"
    );
    assert!(inputs.is_empty(), "the driver pops them from the queue");
    assert_eq!(lines, Vec::new());
    // The end of the stream comes from its spans, with no strict scan before the route.
    assert_eq!(
        tail,
        Some(EofTail {
            newlines: 3,
            unknown: false
        })
    );
    assert_eq!(
        lazy.expect("deferred")[0].spans,
        vec![(0, 1), (2, 9), (10, 13)]
    );
    // A stream the route turns down, or that is not UTF-8, still gets the strict scan.
    let (_, (_, tail), ..) = read(&["jq", "inputs", &bare_end]);
    assert_eq!(
        tail,
        Some(EofTail::of(&[b"1\n2\n007".as_slice()], false, &[], false))
    );
    let (inputs, (_, tail), ..) = read(&["jq", "inputs", &latin1]);
    assert!(inputs.is_empty(), "the substituted text is still clean");
    assert_eq!(tail, Some(scanned));
    // Not with `-s`.
    for argv in [
        vec!["jq", "-s", "inputs", &clean],
        vec!["jq", "-n", "-s", "inputs", &clean],
        vec!["jq", "-s", "inputs", &clean, &clean],
    ] {
        let (inputs, _, _, _, lazy) = read(&argv);
        assert!(lazy.is_none(), "{argv:?}");
        assert!(!inputs.is_empty(), "{argv:?}");
    }
    // Several files are one source each (#5857).
    for argv in [
        vec!["jq", "inputs", &clean, &clean],
        vec!["jq", "-n", "inputs", &clean, &clean],
    ] {
        let (inputs, _, _, _, lazy) = read(&argv);
        assert!(inputs.is_empty(), "{argv:?}");
        let lazy = lazy.expect("deferred");
        assert_eq!(lazy.len(), 2, "{argv:?}");
        assert_eq!(
            (lazy[0].source, lazy[1].source),
            (0, 1),
            "one source tag per file: {argv:?}"
        );
    }
    // A plain `--stream` walk without `-n` is read by the stream reader too (#5498): the driver
    // loop pops its events, so nothing is queued up front, and the reader takes exactly the
    // runs `stream_walk_by_reader` names.
    // #8114: so is `--seq --stream`, which is no plain walk (its faults are the main loop's
    // warnings) but reads through the queue whatever the program: the third column.
    for (argv, by_reader, seq_reader) in [
        (vec!["jq", "--stream", "inputs", &clean], true, false),
        (vec!["jq", "--stream", "-c", "inputs", &clean], true, false),
        (vec!["jq", "--stream", "-s", "inputs", &clean], false, false),
        (
            vec!["jq", "--stream", "--seq", "inputs", &clean],
            false,
            true,
        ),
        (vec!["jq", "--stream", "-R", "inputs", &clean], false, false),
        (
            vec!["jq", "--stream", "--input-dsv", ",", "inputs", &clean],
            false,
            false,
        ),
        // #7571: a plain `--stream-errors` walk is read by the reader too.
        (vec!["jq", "--stream-errors", "inputs", &clean], true, false),
        (
            vec!["jq", "--stream-errors", "-s", "inputs", &clean],
            false,
            false,
        ),
        (
            vec!["jq", "--stream-errors", "--seq", "inputs", &clean],
            false,
            true,
        ),
        (
            vec!["jq", "--stream", "--seq", "-s", "inputs", &clean],
            false,
            false,
        ),
        (vec!["jq", "inputs", &clean], false, false),
    ] {
        let cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        assert_eq!(walk_by_stream_reader(&cmd), by_reader, "{argv:?}");
        assert_eq!(
            stream_walk_by_reader(&cmd),
            by_reader && !cmd.stream_errors,
            "{argv:?}"
        );
        let (inputs, _, _, _, lazy) = read(&argv);
        let stream = LAZY_STREAM_INPUTS.with(|slot| slot.borrow_mut().take());
        assert_eq!(
            stream.is_some(),
            by_reader || seq_reader,
            "{argv:?}: the reader serves a plain walk and `--seq`, and only those"
        );
        if by_reader || seq_reader {
            assert!(inputs.is_empty() && lazy.is_none(), "{argv:?}");
        }
    }
    // A stream that turns malformed keeps its clean start lazy (#5853); the number last before
    // the fault is left to the eager loop, which reads the rest.
    let broken = write("broken.json", "1\n2\n3\n}\n");
    for argv in [
        vec!["jq", "inputs", &broken],
        vec!["jq", "-n", "inputs", &broken],
    ] {
        let (inputs, _, _, resumed, lazy) = read(&argv);
        let lazy = lazy.expect("the clean start is deferred");
        assert_eq!(lazy[0].spans, vec![(0, 1), (2, 3)], "{argv:?}");
        assert_eq!(inputs, vec![OwnedValue::Int(3)], "{argv:?}");
        assert_eq!(resumed, 1, "{argv:?}");
    }
    // A lazy start under a quarter of the stream is not worth keeping its text for: the eager
    // route reads the lot, as it did before.
    let early = write("early.json", "1\n}\n2\n3\n4\n5\n6\n7\n");
    let (inputs, _, _, resumed, lazy) = read(&["jq", "-n", "inputs", &early]);
    assert!(lazy.is_none());
    assert_eq!(inputs.len(), 7);
    assert_eq!(resumed, 1);
    // `--stream` and `--stream-errors` are read as the program asks too, by jq's streaming
    // parser rather than from spans (#5498): nothing is queued up front.
    for flag in ["--stream", "--stream-errors"] {
        let argv = ["jq", "-n", flag, "inputs", &clean];
        let (inputs, _, _, _, lazy) = read(&argv);
        assert!(inputs.is_empty() && lazy.is_none(), "{argv:?}");
        let stream = LAZY_STREAM_INPUTS.with(|slot| slot.borrow_mut().take());
        assert!(stream.is_some(), "{argv:?} is read by the stream reader");
    }
}

/// #5498: the #5661 producer answers each document with jq's line for it, then the end it was
/// given, and drops the stream's text with its last document rather than at the read past it,
/// so a program that reads exactly every document does not keep the text for the rest of the
/// run. The pin must be able to fail: it does, without the `stream = None` that drops it.
#[test]
fn the_lazy_json_producer_drops_the_text_with_its_last_document_5498() {
    let text = std::rc::Rc::new(String::from("1\n{\"a\":2}\n\n[3]\n"));
    let mut producer = lazy_json_producer(
        LazyJsonInputs {
            text: std::rc::Rc::clone(&text),
            spans: vec![(0, 1), (2, 9), (11, 14)],
            source: 3,
            seam: Seam::NONE,
            more: None,
            file_start: StreamOrigin::ALONE.file,
            ends_stream: false,
            stitched: false,
            dropped: DroppedText::default(),
            lossy: None,
        },
        Some((3, 4)),
    );
    // `jq -nc '[inputs|input_line_number]'` on the same text is `[1,2,4]`.
    for (want, line) in [("1", 1), (r#"{"a":2}"#, 2), ("[3]", 4)] {
        match producer() {
            jq::ProducedInput::Document(value, 3, got) => {
                assert_eq!((value.to_json(), got), (want.to_string(), line));
            }
            other => panic!("expected {want} at line {line}, got {other:?}"),
        }
    }
    assert_eq!(
        std::rc::Rc::strong_count(&text),
        1,
        "the text goes with the last document"
    );
    assert!(matches!(producer(), jq::ProducedInput::End(Some((3, 4)))));
    assert!(matches!(
        lazy_json_producer(
            LazyJsonInputs {
                text,
                spans: Vec::new(),
                source: 0,
                seam: Seam::NONE,
                more: None,
                file_start: StreamOrigin::ALONE.file,
                ends_stream: false,
                stitched: false,
                dropped: DroppedText::default(),
                lossy: None,
            },
            None,
        )(),
        jq::ProducedInput::End(None)
    ));
}

/// #3470: which programs `m2_has_stderr_effect` keeps off the M2 fast
/// path. It must see an effect buried in a computed key, a slice bound or
/// a `*_by` filter, and must leave every ordinary shape alone.
#[test]
fn m2_has_stderr_effect_finds_nested_effects_only_3470() {
    let has = |filter: &str| m2_has_stderr_effect(&jq::parse(filter).unwrap());
    for filter in [
        r#"first(.[("x"|stderr)])"#,
        r#"first(.[("x"|stderr):])"#,
        r#"first(.[("x"|debug)])"#,
        r#"first(.[("x"|debug("m"))])"#,
        r#"sort_by(("x"|stderr) | error("e"))"#,
        r#"map(.[("x"|stderr)])"#,
    ] {
        assert!(has(filter), "{filter}");
    }
    for filter in [
        "first(.[0])",
        "map(.)",
        "sort_by(.a)",
        ".a.b",
        r#"first(.[("x")])"#,
        "min_by(.a)",
    ] {
        assert!(!has(filter), "{filter}");
    }
}

/// #5338: how a directive's `search` metadata becomes a list of directories. The rows were
/// captured from jq 1.7.1; `~/` and `$ORIGIN/` cannot be pinned through the CLI, since the
/// first needs a `HOME` and the second jq's own directory.
#[test]
fn directive_search_expands_each_entry_like_jq_5338() {
    let meta = |value: MetaValue| vec![("search".to_string(), value)];
    let string = |text: &str| MetaValue::String(text.to_string());
    let search = |value: MetaValue| {
        directive_search(
            Some(&meta(value)),
            Path::new("mod/dir"),
            Path::new("/opt/jq"),
        )
    };
    let paths = |dirs: &[&str]| Some(dirs.iter().map(PathBuf::from).collect::<Vec<_>>());

    // A string is a list of one; an array keeps its string entries.
    assert_eq!(search(string("L1")), paths(&["mod/dir/L1"]));
    assert_eq!(
        search(MetaValue::Array(vec![
            string("a"),
            MetaValue::Number(jq::Literal::Int(1)),
            string("/abs"),
            string("."),
            string(""),
            string("$ORIGIN/lib"),
        ])),
        paths(&["mod/dir/a", "/abs", ".", "mod/dir/", "/opt/jq/lib"])
    );
    // Anything else is an empty list, which finds nothing.
    for value in [
        MetaValue::Null,
        MetaValue::Number(jq::Literal::Int(1)),
        MetaValue::Bool(true),
        MetaValue::Object(Vec::new()),
    ] {
        assert_eq!(search(value), Some(Vec::new()));
    }
    // No `search` key, or no metadata at all, leaves the default list.
    let other = vec![("other".to_string(), MetaValue::Null)];
    assert_eq!(
        directive_search(Some(&other), Path::new("."), Path::new(".")),
        None
    );
    assert_eq!(directive_search(None, Path::new("."), Path::new(".")), None);
}

/// #5338: `~/` is `$HOME`, and finds nothing where there is none.
#[test]
fn home_relative_search_entry_needs_home_5338() {
    let expand = |home: Option<&str>| {
        expand_search_entry_with("~/lib", home.map(Path::new), Path::new("."), Path::new("."))
    };
    assert_eq!(expand(Some("/h")), Some(PathBuf::from("/h/lib")));
    assert_eq!(expand(None), None);
    // Only a leading `~/` is special.
    assert_eq!(
        expand_search_entry_with("~lib", None, Path::new("o"), Path::new(".")),
        Some(PathBuf::from("o/~lib"))
    );
}

/// #7881: an `--argjson` text and a `--jsonargs` word are parsed once: the option walk parses
/// each to check it where jq's option loop does (#7712) and the run binds the value it built.
mod argjson_parsed_once_7881 {
    use super::*;

    fn parses() -> usize {
        ARG_JSON_PARSES.with(std::cell::Cell::get)
    }

    /// `words` read as `succinctly jq` reads its argv, then bound: the parses the walk made, the
    /// parses in all, and the context.
    fn bind(words: &[&str]) -> (usize, usize, EvalContext) {
        ARG_JSON_PARSES.with(|n| n.set(0));
        let argv = words.iter().map(std::ffi::OsString::from).collect();
        let mut cmd = crate::cli::parse_jq(argv, None);
        let walked = parses();
        cmd.resolve_positional_args();
        let context =
            build_context(&mut cmd).unwrap_or_else(|_| panic!("build_context refused {words:?}"));
        (walked, parses(), context)
    }

    #[test]
    fn each_text_is_parsed_once_and_binds_the_value_the_walk_built() {
        let (walked, total, context) = bind(&[
            "jq",
            "-n",
            "--argjson",
            "a",
            "[1.50,2]",
            "--jsonargs",
            "$a",
            "1.000",
            "--argjson",
            "b",
            r#"{"k":1e1000}"#,
            "--args",
            "3",
            "--jsonargs",
            "[1.50,2]",
        ]);
        assert_eq!((walked, total), (4, 4));
        assert_eq!(context.named["a"].to_json(), "[1.50,2]");
        assert_eq!(context.named["b"].to_json(), r#"{"k":1E+1000}"#);
        let positional: Vec<String> = context.positional.iter().map(OwnedValue::to_json).collect();
        assert_eq!(positional, ["1.000", "\"3\"", "[1.50,2]"]);
    }

    /// A name an earlier flag bound is skipped unread by both, so nothing is kept for it and
    /// the texts after it still meet their own values.
    #[test]
    fn a_skipped_text_is_parsed_by_neither() {
        let (walked, total, context) = bind(&[
            "jq",
            "-n",
            "--arg",
            "a",
            "x",
            "--argjson",
            "a",
            "{bad",
            "--argjson",
            "a",
            "1",
            "--argjson",
            "b",
            "2.0",
            ".",
        ]);
        assert_eq!((walked, total), (1, 1));
        assert_eq!(context.named["a"].to_json(), "\"x\"");
        assert_eq!(context.named["b"].to_json(), "2.0");
    }

    /// argv is kept only beside a kept value (#7907): a run with none frees it where it always
    /// did, so its heap, and the allocator's work for the rest of the run, are what they were.
    #[test]
    fn argv_is_kept_only_beside_a_kept_value() {
        let parse = |words: &[&str]| {
            let argv = words.iter().map(std::ffi::OsString::from).collect();
            crate::cli::parse_jq(argv, None).checked_json
        };
        let none = parse(&["jq", "-n", "--arg", "a", "1", "."]);
        assert!(!none.kept_any() && none.words.is_empty());
        // A skipped `--argjson` keeps nothing either.
        let skipped = parse(&["jq", "-n", "--arg", "a", "1", "--argjson", "a", "2", "."]);
        assert!(!skipped.kept_any() && skipped.words.is_empty());
        let named = parse(&["jq", "-n", "--argjson", "a", "1", "."]);
        assert!(named.kept_any() && named.words.len() == 6);
        let word = parse(&["jq", "-n", ".", "--jsonargs", "1"]);
        assert!(word.kept_any() && word.words.len() == 5);
    }

    /// A `JqCommand` the walk did not read parses each text when it binds it, as before.
    #[test]
    fn a_command_the_walk_did_not_read_parses_when_it_binds() {
        use clap::Parser;
        ARG_JSON_PARSES.with(|n| n.set(0));
        let mut cmd =
            JqCommand::try_parse_from(["jq", "-n", "--argjson", "a", "1.0", "."]).unwrap();
        let context = build_context(&mut cmd).unwrap_or_else(|_| panic!("refused"));
        assert_eq!(parses(), 1);
        assert_eq!(context.named["a"].to_json(), "1.0");
    }

    /// A kept value is handed over only for a text of its own word's bytes, and only once.
    #[test]
    fn a_kept_value_answers_only_its_own_text() {
        let words: Vec<std::ffi::OsString> = ["jq", "1.0", "{", "[nan]"].map(Into::into).to_vec();
        let mut checked = CheckedJson::default();
        assert!(checked.check_argjson(&words[1], 1));
        assert!(!checked.check_argjson(&words[2], 2));
        assert!(checked.check_jsonargs_word(&words[3], 3));
        ARG_JSON_PARSES.with(|n| n.set(0));
        // Without the words nothing kept can be matched: every text is parsed.
        let unmatched = CheckedJson::value_of(&mut checked.argjson, &[], "1.0").unwrap();
        assert_eq!((unmatched.to_json(), parses()), ("1.0".to_string(), 1));
        checked.set_words(words);
        let CheckedJson {
            words,
            argjson,
            jsonargs,
        } = &mut checked;
        // Another text: parsed, and the kept value stays for its own.
        let other = CheckedJson::value_of(argjson, words, "2").unwrap();
        assert_eq!((other.to_json(), parses()), ("2".to_string(), 2));
        let kept = CheckedJson::value_of(argjson, words, "1.0").unwrap();
        assert_eq!((kept.to_json(), parses()), ("1.0".to_string(), 2));
        // Taken: the same text again is a parse of its own.
        let again = CheckedJson::value_of(argjson, words, "1.0").unwrap();
        assert_eq!((again.to_json(), parses()), ("1.0".to_string(), 3));
        // The two flags keep their values apart, and a text that is not JSON is still refused.
        assert!(CheckedJson::value_of(argjson, words, "{").is_err());
        let word = CheckedJson::value_of(jsonargs, words, "[nan]").unwrap();
        assert_eq!((word.to_json(), parses()), ("[null]".to_string(), 4));
    }

    /// A word that is not UTF-8 is checked through the text jq makes of it, and binds the
    /// same value by a parse of that text.
    #[cfg(unix)]
    #[test]
    fn a_word_that_is_not_utf8_is_checked_and_then_parsed() {
        use std::os::unix::ffi::OsStringExt;
        let word = std::ffi::OsString::from_vec(b"\"a\xffb\"".to_vec());
        let mut checked = CheckedJson::default();
        assert!(checked.check_argjson(&word, 1));
        assert!(checked.argjson.is_empty());
        let bare = std::ffi::OsString::from_vec(b"\xff".to_vec());
        assert!(!checked.check_argjson(&bare, 1));
    }
}

/// #5154: the named-variable flags apply in argv order and a name keeps its first value.
mod named_flag_order_5154 {
    use super::*;
    use clap::Parser;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    fn context(words: &[&str], with_order: bool) -> EvalContext {
        let mut cmd = JqCommand::try_parse_from(words.iter().copied()).unwrap();
        if with_order {
            cmd.named_order = named_flag_order(&argv(words));
        }
        build_context(&mut cmd).unwrap_or_else(|_| panic!("build_context refused {words:?}"))
    }

    fn names(context: &EvalContext) -> Vec<&str> {
        context.named.keys().map(String::as_str).collect()
    }

    /// Every top-level named string is shared once (#5713), and nothing else is: a clone of
    /// `context.named` (what `$ARGS` and `substitute_vars` take) then shares storage with it,
    /// which a program reading an 84 MB `--rawfile` twenty times depends on. Deleting the
    /// loop, or running it after those clones, fails this.
    #[test]
    fn named_strings_are_shared_once_before_anything_clones_them_5713() {
        let mut context = EvalContext::default();
        context
            .named
            .insert("s".to_string(), OwnedValue::String("x".repeat(5000).into()));
        context.named.insert("n".to_string(), OwnedValue::Int(1));
        share_named_strings(&mut context);
        let (OwnedValue::String(held), Some(OwnedValue::String(cloned))) =
            (&context.named["s"], context.named.get("s").cloned())
        else {
            panic!("`s` stays a string");
        };
        assert!(held.is_shared(), "the named string is promoted");
        assert!(held.ptr_eq(&cloned), "a clone of it is a refcount");
        assert!(matches!(context.named["n"], OwnedValue::Int(1)));
    }

    #[test]
    fn the_scan_keeps_the_order_and_skips_each_flags_two_words() {
        use NamedFlag::*;
        assert_eq!(
            named_flag_order(&argv(&[
                "jq",
                "-n",
                "--rawfile",
                "r",
                "/dev/null",
                "--arg",
                "a",
                "1",
                "--slurpfile",
                "s",
                "/dev/null",
                "--argjson",
                "j",
                "2",
                ".",
            ])),
            vec![RawFile, Arg, SlurpFile, ArgJson]
        );
        // a value that spells a flag is a value; a `--` ends the scan
        assert_eq!(
            named_flag_order(&argv(&[
                "jq", "--arg", "--arg", "v", "--", "--arg", "x", "y"
            ])),
            vec![Arg]
        );
        // ...whichever option takes it (`-L DIR`)
        assert_eq!(
            named_flag_order(&argv(&[
                "jq",
                "-L",
                "--arg",
                "--rawfile",
                "r",
                "/dev/null",
                "--arg",
                "a",
                "1",
            ])),
            vec![RawFile, Arg]
        );
        assert_eq!(named_flag_order(&argv(&["jq", "-n", "."])), vec![]);
    }

    /// #7260: the order `parse_jq` reads off clap's matches is the argv scan's, on every command
    /// line the scan's own tests use and on the perf suite's `args_many`; below two flags both mean
    /// "no order to keep", which the matches spell as empty.
    #[test]
    fn the_order_from_clap_matches_is_the_argv_scans_7260() {
        use clap::CommandFactory;
        let lines: &[&[&str]] = &[
            &[
                "jq",
                "-n",
                "--rawfile",
                "r",
                "/dev/null",
                "--arg",
                "a",
                "1",
                "--slurpfile",
                "s",
                "/dev/null",
                "--argjson",
                "j",
                "2",
                ".",
            ],
            &["jq", "--arg", "--arg", "v", "--", "--arg", "x", "y"],
            &[
                "jq",
                "-L",
                "--arg",
                "--rawfile",
                "r",
                "/dev/null",
                "--arg",
                "a",
                "1",
            ],
            &["jq", "-n", "."],
            &["jq", "-n", "--argjson", "j", "1", "--arg", "a", "2", "."],
            &[
                "jq",
                "--arg",
                "a",
                "1",
                "-n",
                "--arg",
                "b",
                "-2",
                "--argjson",
                "c",
                "3",
                "-c",
                ".",
            ],
            &[
                "jq",
                "-n",
                "--arg",
                "a",
                "1",
                "--args",
                "$ARGS",
                "x",
                "--argjson",
                "b",
                "2",
            ],
            &[
                "jq",
                "-n",
                "--arg",
                "a",
                "1",
                "--arg",
                "b",
                "two",
                "--arg",
                "c",
                "3",
                "--arg",
                "d",
                "four",
                "--arg",
                "e",
                "5",
                "--arg",
                "f",
                "six",
                "--arg",
                "g",
                "7",
                "--arg",
                "h",
                "eight",
                "--argjson",
                "i",
                "9",
                "--argjson",
                "j",
                "[10,11]",
                "--argjson",
                "k",
                "{\"l\":12}",
                "[$a,$b,$c,$d,$e,$f,$g,$h,$i,$j,$k]|length",
            ],
        ];
        for words in lines {
            // Parsed as `parse_jq` parses: clap sees only the options the argv walk found.
            let mut command = JqCommand::command();
            command.build();
            let walked = crate::cli::walk_jq_argv(&command, words)
                .unwrap_or_else(|e| panic!("{words:?}: {e:?}"));
            let matches = command
                .try_get_matches_from_mut(walked.options)
                .unwrap_or_else(|e| panic!("{words:?}: {e}"));
            let scan = named_flag_order(&argv(words));
            let want = if scan.len() < 2 { vec![] } else { scan };
            assert_eq!(named_flag_order_of(&matches), want, "{words:?}");
        }
    }

    #[test]
    fn flags_of_different_kinds_apply_in_the_order_given_and_the_first_name_wins() {
        let words = [
            "jq",
            "-n",
            "--argjson",
            "j",
            "1",
            "--arg",
            "a",
            "2",
            "--arg",
            "j",
            "3",
            ".",
        ];
        let ctx = context(&words, true);
        assert_eq!(names(&ctx), ["j", "a"]);
        assert_eq!(ctx.named["j"], OwnedValue::Int(1));
    }

    #[test]
    fn without_an_argv_order_the_flags_apply_grouped_by_kind() {
        // `named_order` empty (a caller that did not scan argv): the order clap's per-flag vectors give
        let words = ["jq", "-n", "--argjson", "j", "1", "--arg", "a", "2", "."];
        let ctx = context(&words, false);
        assert_eq!(names(&ctx), ["a", "j"]);
    }

    #[test]
    fn a_malformed_later_duplicate_is_not_read() {
        let words = [
            "jq",
            "-n",
            "--arg",
            "a",
            "1",
            "--argjson",
            "a",
            "{bad",
            "--slurpfile",
            "a",
            "/nonexistent",
            "--rawfile",
            "a",
            "/nonexistent",
            ".",
        ];
        let ctx = context(&words, true);
        assert_eq!(ctx.named["a"], OwnedValue::String("1".into()));
    }
}

/// #3412: `resolve_positional_args` on clap's own captures, without the
/// CLI. `argv` is parsed exactly as `succinctly jq` parses it, so each
/// row starts from what the greedy `--args`/`--jsonargs` flags really
/// capture.
mod resolve_positional_args_3412 {
    use super::*;
    use clap::Parser;

    fn resolved(argv: &[&str]) -> (Option<std::ffi::OsString>, Vec<PositionalWord>) {
        let mut cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
        cmd.resolve_positional_args();
        (cmd.filter, cmd.positional_words)
    }

    fn s(text: &str) -> PositionalWord {
        PositionalWord::Str(text.to_string())
    }

    fn j(text: &str) -> PositionalWord {
        PositionalWord::Json(text.to_string())
    }

    #[test]
    fn first_word_after_the_flag_is_the_filter() {
        assert_eq!(
            resolved(&["jq", "--args", ".x", "a", "b"]),
            (Some(".x".into()), vec![s("a"), s("b")])
        );
        assert_eq!(
            resolved(&["jq", "--jsonargs", ".x", "1"]),
            (Some(".x".into()), vec![j("1")])
        );
    }

    #[test]
    fn a_filter_given_first_is_kept_and_every_word_is_positional() {
        assert_eq!(
            resolved(&["jq", ".x", "--args", "a", "--jsonargs", "1"]),
            (Some(".x".into()), vec![s("a"), j("1")])
        );
    }

    #[test]
    fn later_flags_switch_mode_and_double_dash_ends_the_switches() {
        assert_eq!(
            resolved(&[
                "jq",
                "--jsonargs",
                ".x",
                "1",
                "--args",
                "a",
                "--",
                "--jsonargs"
            ]),
            (Some(".x".into()), vec![j("1"), s("a"), s("--jsonargs")])
        );
    }

    #[test]
    fn from_file_supplies_the_program_so_no_word_becomes_the_filter() {
        let (filter, words) = resolved(&["jq", "-f", "prog.jq", "--args", "a", "b"]);
        assert_eq!(filter, None);
        assert_eq!(words, vec![s("a"), s("b")]);
    }

    /// #7439: `-f` is a flag, and the first positional word is the program file wherever it
    /// sits, after `--args` included; with no word at all there is none.
    #[test]
    fn from_file_takes_the_first_positional_word_as_the_program_file() {
        type Resolved = (
            Option<std::ffi::OsString>,
            Option<PathBuf>,
            Vec<std::ffi::OsString>,
        );
        fn program_file(argv: &[&str]) -> Resolved {
            let mut cmd = JqCommand::try_parse_from(argv.iter().copied()).unwrap();
            cmd.resolve_positional_args();
            (cmd.filter, cmd.program_file, cmd.files)
        }
        let file = |p: &str| Some(PathBuf::from(p));
        assert_eq!(
            program_file(&["jq", "-f", "-r", "prog.jq", "in.json"]),
            (None, file("prog.jq"), vec!["in.json".into()])
        );
        assert_eq!(
            program_file(&["jq", "prog.jq", "in.json", "-f"]),
            (None, file("prog.jq"), vec!["in.json".into()])
        );
        assert_eq!(
            program_file(&["jq", "-f", "--args", "prog.jq", "a"]),
            (None, file("prog.jq"), vec![])
        );
        assert_eq!(program_file(&["jq", "-n", "-f"]), (None, None, vec![]));
        assert_eq!(
            program_file(&["jq", "prog.jq", "in.json"]),
            (Some("prog.jq".into()), None, vec!["in.json".into()])
        );
    }

    /// jq's program is the first *non-option* word. Applying an option
    /// is the hoist's job (#3447), not this resolver's, but an
    /// option-shaped word that reaches it must not become the program
    /// either; a `-7`-style word is not option-shaped.
    #[test]
    fn an_option_shaped_word_is_never_taken_as_the_filter() {
        let (filter, _) = resolved(&["jq", "--args", "-c", ".x", "a"]);
        assert_eq!(filter, Some(".x".into()));
        let (filter, words) = resolved(&["jq", "--jsonargs", "-7", "-8"]);
        assert_eq!(filter, Some("-7".into()));
        assert_eq!(words, vec![j("-8")]);
    }

    #[test]
    fn nothing_captured_leaves_the_command_alone() {
        let mut cmd = JqCommand::try_parse_from(["jq", ".x", "in.json"]).unwrap();
        cmd.resolve_positional_args();
        assert_eq!(cmd.filter, Some(".x".into()));
        assert!(
            cmd.positional_words.is_empty(),
            "{:?}",
            cmd.positional_words
        );
        assert!(!cmd.positional_mode);
    }
}

/// #3313: `error_report_rank`'s walk, pinned on a hand-built module graph
/// independently of the CLI.
mod error_report_rank_3313 {
    use super::*;

    fn call(origin: Option<u32>, name: &str) -> jq::ResolveError {
        jq::ResolveError::Call(jq::UnresolvedCall {
            name: name.to_string(),
            arity: 0,
            origin,
            occurrence_index: 0,
            module_def: None,
        })
    }

    /// `cerr`(1) includes `serr`(2); the program includes `cerr`,
    /// `other`(3), `serr` in that order. jq reports `serr`, `other`,
    /// `cerr`: `serr` is ranked at its first reach as a top-level
    /// directive, not at its later position as `cerr`'s dependency.
    #[test]
    fn a_module_is_ranked_at_its_first_reach() {
        let mut loader = ModuleLoader::new(&[]);
        loader.deps_of.insert(1, vec![(0, 2)]);
        loader.top_ids = vec![(0, 1), (1, 3), (2, 2)];
        let rank = loader.error_report_rank();
        assert_eq!(rank, BTreeMap::from([(2, 0), (3, 1), (1, 2)]));
    }

    /// A module's dependencies come before it, last-declared first, and a
    /// shared dependency (`base`, 3, under `l`(1) and `r`(2)) once.
    #[test]
    fn dependencies_precede_their_module_last_declared_first() {
        let mut loader = ModuleLoader::new(&[]);
        loader.deps_of.insert(1, vec![(0, 3)]);
        loader.deps_of.insert(2, vec![(0, 3)]);
        loader.deps_of.insert(4, vec![(0, 1), (1, 2)]);
        loader.top_ids = vec![(0, 4)];
        let rank = loader.error_report_rank();
        assert_eq!(rank, BTreeMap::from([(3, 0), (2, 1), (1, 2), (4, 3)]));
    }

    /// Modules by rank, then `~/.jq` alongside any module the walk never
    /// reached (defensive), then the main filter; stable within each.
    #[test]
    fn report_order_groups_modules_home_and_main() {
        let mut loader = ModuleLoader::new(&[]);
        loader.top_ids = vec![(0, 1), (1, 2)];
        let errors = [
            call(None, "main"),
            call(Some(AUTO_LOAD_RUN_ID), "home"),
            call(Some(1), "first_a"),
            call(Some(9), "unranked"),
            call(Some(2), "second"),
            call(Some(1), "first_b"),
        ];
        let names: Vec<&str> = jq_report_order(&errors, &loader)
            .into_iter()
            .map(|e| match e {
                jq::ResolveError::Call(c) => c.name.as_str(),
                other => panic!("only calls were built: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable: this test builds only ResolveError::Call values (#3313)"
            })
            .collect();
        assert_eq!(
            names,
            ["second", "first_a", "first_b", "home", "unranked", "main"]
        );
    }

    /// No module error at all: the order is the resolver's, untouched.
    #[test]
    fn report_order_leaves_main_only_errors_alone() {
        let loader = ModuleLoader::new(&[]);
        let errors = [call(None, "b"), call(None, "a")];
        let ordered = jq_report_order(&errors, &loader);
        assert_eq!(ordered, [&errors[0], &errors[1]]);
    }
}

/// #3261 review: `nesting_depth_panic_message`'s whole point is telling
/// apart two panics that share the identical message template
/// (`assert_depth`, `src/jq/value.rs`) except for the interpolated
/// number -- exact `MAX_NESTING_DEPTH` (256) match only, `None` for
/// everything else, including the different-but-textually-similar
/// `MAX_VALUE_TREE_DEPTH` (384) guard (f2789080a's own narrowing, #1793
/// review). Before #3261 this was reachable end-to-end via `reduce
/// range(400) as $i (null; [.])`, a live 384 panic that proved the
/// narrowing correctly declined to catch it -- #3261 fixed that guard's
/// most common call site to no longer panic at all, orphaning that
/// live coverage. This pins the discrimination directly against the
/// payload shapes a real panic actually produces, independent of
/// whether any call site still panics with either message.
#[test]
fn nesting_depth_panic_message_distinguishes_the_two_guards_3261() {
    use succinctly::jq::eval_generic::{nesting_depth_panic_message, MAX_NESTING_DEPTH};
    let payload_256 = Box::new(format!(
        "nesting depth exceeds limit of {MAX_NESTING_DEPTH}"
    )) as Box<dyn core::any::Any + Send>;
    assert_eq!(
        nesting_depth_panic_message(&*payload_256).as_deref(),
        Some("nesting depth exceeds limit of 256")
    );

    // The exact text `assert_value_tree_depth` panics with today
    // (`MAX_VALUE_TREE_DEPTH`, src/jq/value.rs) -- must NOT match.
    let payload_384 = Box::new("nesting depth exceeds limit of 384".to_string())
        as Box<dyn core::any::Any + Send>;
    assert_eq!(nesting_depth_panic_message(&*payload_384), None);

    // An unrelated panic payload, and the `&'static str` shape a bare
    // `panic!("literal")` produces (defense-in-depth per this
    // function's own doc comment) -- neither matches either.
    let payload_other = Box::new("some other panic".to_string()) as Box<dyn core::any::Any + Send>;
    assert_eq!(nesting_depth_panic_message(&*payload_other), None);
    let payload_static: Box<dyn core::any::Any + Send> = Box::new("literal panic");
    assert_eq!(nesting_depth_panic_message(&*payload_static), None);
}

/// #2951: run ids are interned per resolved module, and a module that
/// cannot be resolved still gets one.
///
/// The unresolvable arm is not reachable through the CLI -- every caller
/// runs after a successful `ensure_module_loaded` -- but it is not dead either:
/// it is what keeps `run_id_for` total, and a run id is only ever a
/// diagnostic key, never a correctness one (`scan_scope` pairs a begin
/// marker with an end by nesting, not by id). Unit-tested rather than
/// left as an uncovered defensive line.
mod run_id_interning_2951 {
    use super::*;

    #[test]
    fn unresolvable_module_still_gets_a_stable_id() {
        let mut loader = ModuleLoader::new(&[]);
        let first = loader.run_id_for(&Target::plain("no-such-module-anywhere"));
        let again = loader.run_id_for(&Target::plain("no-such-module-anywhere"));
        assert_eq!(first, again, "the same path must intern to one id");

        let other = loader.run_id_for(&Target::plain("a-different-missing-module"));
        assert_ne!(first, other, "distinct paths get distinct ids");

        // `~/.jq`'s reserved id is never handed out to a module.
        assert_ne!(first, AUTO_LOAD_RUN_ID);
        assert_ne!(other, AUTO_LOAD_RUN_ID);

        // Every id maps back to something nameable, which is the only
        // thing the id is for.
        assert_eq!(
            loader.run_origin(first),
            Some("no-such-module-anywhere"),
            "an unresolvable module is keyed by the path as written"
        );
        assert_eq!(loader.run_origin(u32::MAX), None, "unknown id");
    }
}

/// #2955: the processed program grows *linearly* with the depth of a
/// module chain whose defs each call more than one def from the level
/// below.
///
/// The issue's own generator: `L` levels of `D` defs, each calling `F`
/// defs of the level below, resolved at the top. Binding by copying the
/// dependency ASTs into every caller held `F^L` copies of the bottom
/// level; linking each dependency module once and forwarding to it holds
/// each body once. A wall-clock or RSS bound would flake on a loaded CI
/// box, so this counts `Expr` nodes instead and asserts the per-level
/// delta is constant -- a `~/.jq` on the developer's machine adds the
/// same constant to all three counts and cancels out.
///
/// Against the copying loader this read 1253 / 5093 / 20453 nodes at
/// L = 6 / 8 / 10 (deltas 3840 and 15360: x4 per two levels, as `F^L`
/// predicts, and it failed here); with linking the deltas are equal.
mod link_size_guard_2955 {
    use super::*;

    fn generate(dir: &std::path::Path, levels: usize, defs: usize, fan_out: usize) {
        let mut m0 = String::new();
        for i in 0..defs {
            m0.push_str(&format!("def f0_{i}: {i};\n"));
        }
        std::fs::write(dir.join("m0.jq"), m0).expect("write m0");
        for lvl in 1..levels {
            let mut src = format!("include \"m{}\";\n", lvl - 1);
            for i in 0..defs {
                let calls: Vec<String> = (0..fan_out)
                    .map(|k| format!("f{}_{}", lvl - 1, (i + k) % defs))
                    .collect();
                src.push_str(&format!("def f{lvl}_{i}: {};\n", calls.join(" + ")));
            }
            std::fs::write(dir.join(format!("m{lvl}.jq")), src).expect("write module");
        }
    }

    fn node_count(levels: usize) -> usize {
        let dir = tempfile::tempdir().expect("tempdir");
        generate(dir.path(), levels, 4, 2);
        let mut loader = ModuleLoader::new(&[dir.path().to_path_buf()]);
        let filter = format!("include \"m{}\"; f{}_0", levels - 1, levels - 1);
        let program = jq::parse_program(&filter).expect("parse");
        // The CLI loads through `unqualified_def_names` first, then
        // `process_program`; mirror that so the memo is exercised the
        // same way.
        loader.unqualified_def_names(&program).expect("names");
        let expr = loader.process_program(&program).expect("process");
        let mut n = 0usize;
        succinctly::jq::walk::any_subexpr(&expr, &mut |_| {
            n += 1;
            false
        });
        n
    }

    #[test]
    fn fan_out_chain_grows_linearly_with_depth() {
        let (n6, n8, n10) = (node_count(6), node_count(8), node_count(10));
        eprintln!("nodes at L = 6 / 8 / 10: {n6} / {n8} / {n10}");
        assert_eq!(
            n8 - n6,
            n10 - n8,
            "per-level growth must be constant: {n6} / {n8} / {n10}"
        );
    }

    /// The shadow-candidate seed (#2395) reads a module's own defs from
    /// the cache, never a link run, so no hidden spelling can reach the
    /// parser.
    #[test]
    fn unqualified_def_names_never_carry_a_link_spelling() {
        let dir = tempfile::tempdir().expect("tempdir");
        generate(dir.path(), 4, 3, 2);
        let mut loader = ModuleLoader::new(&[dir.path().to_path_buf()]);
        let program = jq::parse_program("include \"m3\"; f3_0").expect("parse");
        let names = loader.unqualified_def_names(&program).expect("names");
        assert!(names.contains("f3_0"));
        assert!(!names.contains("f2_0"), "a dependency is not re-exported");
        assert!(
            names.iter().all(|n| !n.starts_with('\u{0}')),
            "hidden spelling leaked: {names:?}"
        );
    }
}

/// #3573: `process_program` ends at the first directive that fails to load
/// and reports the whole program's walk, as `unqualified_def_names` does.
/// The CLI runs `unqualified_def_names` first and so reaches a failing
/// `include`/`import` there; these call `process_program` directly, which
/// is the contract a caller that skips it relies on.
mod process_program_reports_the_walk_3573 {
    use super::*;

    /// The kinds and count of the report `filter` fails with, with `syn.jq`
    /// (a module that does not parse) and `bad.json` (a data file that does
    /// not) on the search path.
    fn failure(filter: &str) -> (Vec<&'static str>, usize) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("syn.jq"), "def f: 1 +;\n").expect("write syn");
        std::fs::write(dir.path().join("bad.json"), "not json").expect("write bad");
        let mut loader = ModuleLoader::new(&[dir.path().to_path_buf()]);
        let program = jq::parse_program(filter).expect("parse");
        let e = loader.process_program(&program).expect_err("must fail");
        let kinds = e
            .entries
            .iter()
            .map(|entry| match entry {
                ReportEntry::NotFound { .. } => "M",
                ReportEntry::Cycle { .. } => "C",
                ReportEntry::Syntax { .. } => "S",
                ReportEntry::Data(_) => "D",
                ReportEntry::MainExpression => "X",
            })
            .collect();
        (kinds, e.errors)
    }

    #[test]
    fn a_failing_include_reports_the_walk() {
        // Last-declared first: the include, then the data import.
        assert_eq!(
            failure("import \"bad\" as $d; include \"syn\"; 1"),
            (vec!["S", "D"], 2)
        );
    }

    /// #5351: a module with a main expression is one entry, counted once, and the walk goes on.
    #[test]
    fn a_module_with_a_main_expression_reports_the_walk() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("syn.jq"), "def f: 1 +;\n").expect("write syn");
        std::fs::write(dir.path().join("main.jq"), "def f: 1; f\n").expect("write main");
        let mut loader = ModuleLoader::new(&[dir.path().to_path_buf()]);
        let program = jq::parse_program("include \"main\"; include \"syn\"; 1").expect("parse");
        let e = loader.process_program(&program).expect_err("must fail");
        let kinds: Vec<&str> = e
            .entries
            .iter()
            .map(|entry| match entry {
                ReportEntry::Syntax { .. } => "S",
                ReportEntry::MainExpression => "X",
                _ => "?",
            })
            .collect();
        assert_eq!((kinds, e.errors), (vec!["S", "X"], 2));
    }

    #[test]
    fn a_failing_module_import_reports_the_walk() {
        assert_eq!(
            failure("import \"syn\" as s; import \"bad\" as $d; 1"),
            (vec!["D", "S"], 2)
        );
    }

    #[test]
    fn a_failing_data_import_reports_the_walk() {
        assert_eq!(
            failure("include \"syn\"; import \"bad\" as $d; 1"),
            (vec!["D", "S"], 2)
        );
    }
}

/// #3153: a module that is both a top-level `include`/`import` and a
/// dependency of another top-level module has its bodies in the
/// processed program **once**, in its link run; its top-level run holds
/// forwarding stubs. Output cannot show the duplicate (both copies
/// answer the same), so this counts it: `helper`'s body is the only
/// place `marker_3153` is called, and before the fix it appeared twice,
/// once per run.
mod top_level_and_linked_module_is_emitted_once_3153 {
    use super::*;

    /// The processed program for `filter`, with `shared` and its
    /// dependent `consumer` on the search path.
    fn process(filter: &str) -> Expr {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("shared.jq"),
            "def marker_3153: 1; def helper: marker_3153 + 1;\n",
        )
        .expect("write shared");
        std::fs::write(
            dir.path().join("consumer.jq"),
            "include \"shared\"; def use_helper: helper;\n",
        )
        .expect("write consumer");
        let mut loader = ModuleLoader::new(&[dir.path().to_path_buf()]);
        let program = jq::parse_program(filter).expect("parse");
        loader.unqualified_def_names(&program).expect("names");
        loader.process_program(&program).expect("process")
    }

    /// How many nodes of `expr` match `pred`.
    fn count(expr: &Expr, pred: impl Fn(&Expr) -> bool) -> usize {
        let mut n = 0usize;
        succinctly::jq::walk::any_subexpr(expr, &mut |node| {
            n += usize::from(pred(node));
            false
        });
        n
    }

    fn marker_calls(filter: &str) -> usize {
        count(
            &process(filter),
            |node| matches!(node, Expr::FuncCall { name, .. } if name == "marker_3153"),
        )
    }

    #[test]
    fn doubly_reached_body_appears_once() {
        for filter in [
            r#"include "shared"; include "consumer"; [helper, use_helper]"#,
            r#"include "consumer"; include "shared"; [helper, use_helper]"#,
            r#"import "shared" as s; include "consumer"; [s::helper, use_helper]"#,
            // Review of #3153: the dependent reaches `helper` under a
            // spelling the top-level run does not use, so the top-level
            // entry is unreached -- and still a second copy until it was
            // dropped.
            r#"import "shared" as s; include "consumer"; use_helper"#,
            r#"include "shared"; include "consumer"; use_helper"#,
            r#"include "shared"; import "consumer" as c; c::use_helper"#,
        ] {
            assert_eq!(marker_calls(filter), 1, "{filter}");
        }
    }

    /// Review of #3153: `marker_3153` is called only from `helper`'s
    /// body, which lives in the link run, so the top-level run carries
    /// nothing for `marker_3153` (only `helper` gets a stub there).
    #[test]
    fn a_sibling_reached_only_through_a_stub_gets_no_stub() {
        for filter in [
            r#"include "shared"; include "consumer"; [helper, use_helper]"#,
            r#"import "shared" as s; include "consumer"; [s::helper, use_helper]"#,
        ] {
            let expr = process(filter);
            let top_level_defs = |spelled: &str| {
                count(
                    &expr,
                    |node| matches!(node, Expr::FuncDef { name, .. } if name == spelled),
                )
            };
            let ns = if filter.starts_with("import") {
                "s::"
            } else {
                ""
            };
            assert_eq!(top_level_defs(&format!("{ns}marker_3153")), 0, "{filter}");
        }
    }

    /// The control: with no dependent, the top-level run keeps its body.
    #[test]
    fn top_level_only_module_keeps_its_body() {
        assert_eq!(marker_calls(r#"include "shared"; helper"#), 1);
    }
}

/// #2955 review: `loaded_modules` must be keyed by the canonical file
/// (`ModuleLoader::run_key`), not the literal path a caller wrote, or two
/// spellings of one module reaching it from different includers (`"dep"`
/// from one, `"./dep"` from another) parse and bind it twice.
///
/// Output was never wrong on this path -- a `dependency_signatures` call
/// records both the `loaded_modules` entry and the `run_id_for`/
/// `run_origins` entry for the same spelling in the same call, so the
/// linking step downstream always found *a* copy of the module -- but
/// before this test's fix, each distinct literal spelling paid its own
/// full parse-and-bind pass, including recursively loading *that*
/// module's own dependencies again. #2955 exists specifically to bound
/// module-loading cost, so a wide fan-out where many consumers each
/// spell a shared leaf module slightly differently would reintroduce
/// part of the duplication the linking fix eliminates.
mod duplicate_spelling_shares_one_load_2955 {
    use super::*;

    #[test]
    fn two_spellings_of_one_module_load_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("common.jq"), "def cfn: 42;\n").expect("write common");
        std::fs::write(
            dir.path().join("s1.jq"),
            "include \"common\";\ndef s1fn: cfn + 1;\n",
        )
        .expect("write s1");
        std::fs::write(
            dir.path().join("s2.jq"),
            "include \"./common\";\ndef s2fn: cfn + 2;\n",
        )
        .expect("write s2");

        let mut loader = ModuleLoader::new(&[dir.path().to_path_buf()]);
        loader
            .ensure_module_loaded(&Target::plain("s1"))
            .expect("load s1");
        loader
            .ensure_module_loaded(&Target::plain("s2"))
            .expect("load s2");

        assert_eq!(
            loader.loaded_modules.len(),
            3,
            "common.jq must load once despite the two spellings (s1, s2 and one \
                 common entry): {:?}",
            loader.loaded_modules.keys().collect::<Vec<_>>()
        );
    }
}

/// #1525: `seq_no_rs_byte_warning` direct unit coverage. Every expected
/// value here was live-verified against the pinned jq 1.7.1 binary
/// (see `tests/jq_cli_tests.rs`'s CLI-level `_1525` tests for the
/// full-invocation equivalents).
mod seq_no_rs_byte_warning_tests {
    use super::*;

    fn warning(sources: &[&[u8]]) -> Option<String> {
        let raw_bytes: Vec<(Option<usize>, Vec<u8>)> = sources
            .iter()
            .enumerate()
            .map(|(i, s)| (Some(i), s.to_vec()))
            .collect();
        seq_no_rs_byte_warning(&raw_bytes)
    }

    fn position(sources: &[&[u8]]) -> Option<(usize, usize)> {
        let raw_bytes: Vec<(Option<usize>, Vec<u8>)> = sources
            .iter()
            .enumerate()
            .map(|(i, s)| (Some(i), s.to_vec()))
            .collect();
        seq_no_rs_byte_position(&raw_bytes)
    }

    /// #5636: the `(line, column)` is the order `-n`'s error words it in, the stream's end
    /// across every source, and a malformed BOM leaves the stream to the reader.
    #[test]
    fn position_is_line_then_column_of_the_stream_end() {
        assert_eq!(position(&[b"1\n"]), Some((2, 0)));
        assert_eq!(position(&[b"1"]), Some((1, 1)));
        assert_eq!(position(&[b"1\n2\n"]), Some((3, 0)));
        assert_eq!(position(&[b"1\n2\n", b"3"]), Some((3, 1)));
        assert_eq!(position(&[b"1\n2\n", b""]), Some((3, 0)));
        assert_eq!(position(&[b""]), Some((1, 0)));
        assert_eq!(position(&[]), None);
        assert_eq!(position(&[b"\x1e1\n"]), None);
        // A BOM prefix that never completes still ends the stream abandoned, at column 0
        // (jq 1.7.1 agrees); `EF B7` is a malformed BOM, which is the reader's case.
        assert_eq!(position(&[b"\xEF\xBB"]), Some((1, 0)));
        assert_eq!(position(&[b"\xEF\xB71\n"]), None);
    }

    /// #7966: every byte before the first RS is counted, a NUL and what follows it in a chunk
    /// with no newline included, and an RS after such a NUL is an RS. jq 1.7.1 counted such a
    /// chunk only up to its NUL (`ab`, NUL, `cd` was column 2, #7340), which the reader no longer
    /// reproduces; jq 1.8.2 and jq master count it whole, and these are 1.8.2's answers. A NUL
    /// before the first RS is never scanned, so it is no `Invalid character`.
    #[test]
    fn position_counts_every_byte_before_an_rs_7966() {
        assert_eq!(position(&[b"ab\x00cd"]), Some((1, 5)));
        assert_eq!(position(&[b"ab\x00\x1ecd"]), None);
        assert_eq!(position(&[b"ab\x00cd\n"]), Some((2, 0)));
        assert_eq!(position(&[b"x\nab\x00cd"]), Some((2, 5)));
        assert_eq!(position(&[b"ab\x00cd", b"ef"]), Some((1, 7)));
        assert_eq!(position(&[b"ab", b"c\x00d"]), Some((1, 5)));
        assert_eq!(position(&[b"\xEF\xBB\xBFab\x00cd"]), Some((1, 5)));
        assert_eq!(position(&[b"x\nab\x00cd\x1e1\nzz"]), None);
    }

    #[test]
    fn rs_byte_anywhere_suppresses_the_warning() {
        assert_eq!(warning(&[b"\x1e1\n"]), None);
        assert_eq!(
            warning(&[b"not valid json"]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 14"
                    .to_string()
            )
        );
        // RS in a *later* source still suppresses it for the whole stream.
        assert_eq!(warning(&[b"junk", b"\x1e1\n"]), None);
    }

    #[test]
    fn no_sources_or_all_empty_sources() {
        assert_eq!(warning(&[]), None);
        assert_eq!(
            warning(&[b""]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 0"
                    .to_string()
            )
        );
        assert_eq!(
            warning(&[b"", b""]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 0"
                    .to_string()
            )
        );
    }

    #[test]
    fn line_and_column_span_multiple_sources() {
        // "ab" + "cd" concatenated -> one line, column 4.
        assert_eq!(
            warning(&[b"ab", b"cd"]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 4"
                    .to_string()
            )
        );
        // A newline crossing a source boundary still counts correctly.
        assert_eq!(
            warning(&[b"ab\n", b"cd"]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 2, column 2"
                    .to_string()
            )
        );
    }

    #[test]
    fn leading_bom_is_stripped_even_after_an_empty_source() {
        const BOM: &[u8] = b"\xEF\xBB\xBF";
        // BOM as the very first source.
        assert_eq!(
            warning(&[&[BOM, b"1 2"].concat()]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 3"
                    .to_string()
            )
        );
        // Regression: an empty leading source must not stop the BOM in
        // the next source from being recognized as the stream's own
        // first bytes.
        assert_eq!(
            warning(&[b"", &[BOM, b"1 2"].concat()]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 3"
                    .to_string()
            )
        );
        // A BOM-*shaped* byte sequence appearing after real content is
        // just ordinary bytes, not stripped.
        assert_eq!(
            warning(&[&[b"x", BOM].concat()]),
            Some(
                "jq: ignoring parse error: Unfinished abandoned text at EOF at line 1, column 4"
                    .to_string()
            )
        );
    }

    /// #7263: the position found a source at a time is the one the byte-at-a-time count it
    /// replaced found, over sources cut at every point of streams with and without an RS,
    /// behind every BOM prefix.
    #[test]
    fn position_a_slice_at_a_time_is_the_bytewise_one_7263() {
        fn bytewise(raw_bytes: &[(Option<usize>, Vec<u8>)]) -> Option<(usize, usize)> {
            if crate::cli::jq_seq_reader::bom_prefix(raw_bytes).malformed {
                return None;
            }
            let (mut line, mut column) = (1usize, 0usize);
            for b in crate::cli::jq_seq_reader::stream_bytes(raw_bytes) {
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
            (!raw_bytes.is_empty()).then_some((line, column))
        }
        let bodies: [&[u8]; 6] = [
            b"",
            b"1 2\n3",
            b"\n\n\nabc\n",
            b"{\"a\":\n[1,2]}\n\n x",
            b"ab\x1ecd\n",
            b"\n\x1e",
        ];
        let prefixes: [&[u8]; 5] = [b"", b"\xEF", b"\xEF\xBB", b"\xEF\xBB\xBF", b"\xEFx"];
        for prefix in prefixes {
            for body in bodies {
                let stream = [prefix, body].concat();
                assert_eq!(position(&[&stream]), bytewise(&[(None, stream.clone())]));
                for cut in 0..=stream.len() {
                    for second in cut..=stream.len() {
                        let parts = [&stream[..cut], &stream[cut..second], &stream[second..]];
                        let owned: Vec<(Option<usize>, Vec<u8>)> =
                            parts.iter().map(|part| (None, part.to_vec())).collect();
                        assert_eq!(position(&parts), bytewise(&owned), "{parts:?}");
                    }
                }
            }
        }
        assert_eq!(position(&[]), None);
    }
}

/// #7462: a run with no program is jq's usage error only when stdin and stdout are both
/// terminals, which `cargo test` never has. A real terminal on each side needs a pty:
/// `python3 - <<'PY'` with `pty.openpty()` as both stdin and stdout of
/// `succinctly jq`, `succinctly jq -c` and `succinctly jq -n` must exit 2 at once with the
/// usage on stderr, as jq 1.7.1 and 1.8.2 do (the manual check recorded in
/// `docs/compliance/jq/limitations.md`).
#[test]
fn test_no_program_is_a_usage_error_only_on_two_terminals_7462() {
    // (has a program, stdin is a terminal, stdout is a terminal, refused)
    for (has_program, stdin, stdout, refused) in [
        (false, true, true, true),
        // A pipe on either side makes the program `.`.
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, false),
        // A program is never missing.
        (true, true, true, false),
        (true, true, false, false),
        (true, false, true, false),
        (true, false, false, false),
    ] {
        assert_eq!(
            no_program_is_a_usage_error(has_program, stdin, stdout),
            refused,
            "program {has_program}, stdin terminal {stdin}, stdout terminal {stdout}"
        );
    }
}

/// #1371: `rewrite_namespaced_calls` runs once, on the freshly parsed
/// program, strictly before evaluation ever builds an `Expr::Shared` or
/// `Expr::DefCall` -- so this pass can never actually receive one from
/// its real caller. Named rather than wildcarded (see the arm's own
/// comment), so exercised directly here: each node must come back
/// unchanged, not e.g. have its nested args silently dropped or
/// rewritten as if it were some other variant.
#[test]
fn test_rewrite_namespaced_calls_passes_through_shared_and_defcall_1371() {
    use std::rc::Rc;

    let shared = Expr::shared(Expr::Identity);
    assert_eq!(rewrite_namespaced_calls(shared.clone()), shared);

    let def_call = Expr::DefCall {
        def: Rc::new(jq::FuncDefData::new(
            "f".to_string(),
            Vec::new(),
            Expr::Identity,
        )),
        args: vec![Expr::Literal(jq::Literal::Int(1))],
        frames: 3,
        bound: jq::BoundBody::default(),
    };
    assert_eq!(rewrite_namespaced_calls(def_call.clone()), def_call);
}

#[test]
fn test_jq_compat_formatter_format_raw_number() {
    // Finite numbers fall through the NaN/Infinity guard unchanged.
    assert_eq!(JqCompatFormatter.format_raw_number(b"42").as_ref(), "42");
    // Overflowed literals echo `format_number_jq_compat`'s own
    // mantissa-preserving reformat, not "null" (#1087 -- #561's original
    // premise, that this function "assumes a finite value," stopped
    // holding once #930 gave it a non-finite special case;
    // confirmed live against jq 1.7.1, `1e400 | .` echoes `1E+400`).
    assert_eq!(
        JqCompatFormatter.format_raw_number(b"1e400").as_ref(),
        "1E+400"
    );
    assert_eq!(
        JqCompatFormatter.format_raw_number(b"-1e400").as_ref(),
        "-1E+400"
    );
}

#[test]
fn test_line_at() {
    // Single value, no trailing newline: jq's counter never advances (#524).
    let bytes = br#"{"a":1}"#;
    assert_eq!(line_at(bytes, bytes.len()), 0);

    // Multi-value, no trailing newline after the last value: both values
    // report the same line jq does, not "line of value + 1" (#524).
    let bytes = b"1\n2";
    let ends = find_json_values(bytes).unwrap();
    assert_eq!(ends, vec![(0, 1), (2, 3)]);
    assert_eq!(line_at(bytes, 1), 1); // "1" ends before the '\n' lookahead
    assert_eq!(line_at(bytes, 3), 1); // "2" ends at EOF, no lookahead byte

    // Container value spanning multiple lines, no trailing newline: jq
    // names the line the value's closing brace is on, not one past it
    // (#524 -- the naive "1 + newlines-before-end" formula overcounts).
    let bytes = b"{\n\"a\":1\n}";
    assert_eq!(line_at(bytes, bytes.len()), 2);

    // With a trailing newline after every value, the lookahead-aware
    // formula agrees with plain "count of newlines up to and including
    // the delimiter" -- unaffected by this fix.
    let bytes = b"1\n2\n";
    assert_eq!(line_at(bytes, 1), 1);
    assert_eq!(line_at(bytes, 3), 2);
}

/// #1213: `LineCounter::advance_to` must return exactly what `line_at`
/// would for the same offset, for every offset in a monotonic sequence
/// -- the whole point of introducing it is replacing a hot loop's
/// repeated `line_at` calls without changing what line number any value
/// gets reported at.
#[test]
fn test_line_counter_matches_line_at_for_monotonic_sequence_1213() {
    let bytes = b"1\n2\n{\n\"a\":1\n}\n3";
    let ends: Vec<usize> = find_json_values(bytes)
        .unwrap()
        .into_iter()
        .map(|(_, end)| end)
        .collect();

    let mut counter = LineCounter::new(bytes);
    for &end in &ends {
        assert_eq!(counter.advance_to(end), line_at(bytes, end), "end={end}");
    }
}

/// A value with no `\n` bytes between it and the previous one (adjacent
/// values with no separator between them, e.g. `12` split into `1` then
/// `2` isn't valid, but two values on the same line with only a space
/// between them is) still gets the correct, un-advanced line number --
/// `advance_to`'s internal scan window can be empty.
#[test]
fn test_line_counter_same_line_consecutive_values_1213() {
    let bytes = b"1 2\n3";
    let mut counter = LineCounter::new(bytes);
    assert_eq!(counter.advance_to(1), 0); // "1" ends before any '\n'
    assert_eq!(counter.advance_to(3), 1); // "2" ends right before the '\n'
    assert_eq!(counter.advance_to(5), 1); // "3" ends at EOF, no lookahead
}

/// #4160: the chunked count must equal the naive one at every length
/// around the 64-byte chunk boundary, for a buffer with no newline, one
/// that is all newlines (the accumulator's worst case) and a mixed one --
/// each also offset by one byte so the chunks are not aligned to the
/// slice start.
/// #4308: a value's line is every newline up to the end of the read that
/// completes it. Each document's expectations are jq 1.7.1's own `(at ...)`
/// lines for `jq -c error` over it.
#[test]
fn test_read_end_line_matches_jq_4308() {
    let lines = |doc: &str| {
        let bytes = doc.as_bytes();
        let mut counter = LineCounter::new(bytes);
        split_json_values(bytes)
            .0
            .iter()
            .map(|&(_, end)| counter.read_end_line(end))
            .collect::<Vec<_>>()
    };
    assert_eq!(lines("1 2\n3\n"), [1, 1, 2]);
    assert_eq!(lines("\"a\" \"b\"\n\n\"c\"\n"), [1, 1, 3]);
    assert_eq!(lines("[1,\n2] 3\n4"), [2, 2, 2]);
    assert_eq!(lines("1\n2"), [1, 1]);
    assert_eq!(lines("1 2 3"), [0, 0, 0]);
    assert_eq!(lines("1 \n"), [1]);
    assert_eq!(lines("{} []\r\n"), [1, 1]);
    // A line longer than one read: a value completed in a full read that
    // ends before the newline does not take it.
    let long = format!("1{}2\n", " ".repeat(5000));
    assert_eq!(lines(&long), [0, 1]);
    // `1` completes at byte 4094, in the first full read; the newline is in
    // the next one.
    let exact = format!("{}1 \n", " ".repeat(4093));
    assert_eq!(lines(&exact), [0]);
    let past = format!("{}1\n", " ".repeat(4094));
    assert_eq!(lines(&past), [1]);
    // Many values on one line (inside one read) resolve without
    // rescanning it per value.
    let wide = "1 ".repeat(2_000) + "\n";
    assert!(lines(&wide).iter().all(|&line| line == 1));
}

/// #4308: a parse error's line is the end of the read in which jq detects
/// it. Expectations are jq 1.7.1's marker after a `try input` reaches the
/// error.
#[test]
fn test_parse_error_line_matches_jq_4308() {
    // The malformed value as `get_inputs` finds it: the first span the
    // strict parse refuses, or where the splitter gave up.
    let at = |doc: &str| {
        let bytes = doc.as_bytes();
        let (spans, split_error) = split_json_values(bytes);
        let start = spans
            .iter()
            .find(|&&(start, end)| span_is_refused_by_jq(&bytes[start..end]))
            .map(|&(start, _)| start)
            .or(split_error)
            .expect("a malformed value");
        parse_error_line(bytes, start, Seam::NONE, false)
    };
    assert_eq!(at("1\n2 }\n\n\n"), 2);
    assert_eq!(at("1\n2\n}\n3\n"), 3);
    assert_eq!(at("0\n[1,\n2,\n}\n"), 4);
    assert_eq!(at("0\n{\"a\":\n1 2}\n"), 3);
    assert_eq!(at("0\n[\n\"a\tb\"]\n"), 3);
    assert_eq!(at("1\n\"ab\ncd\"\n"), 3);
    assert_eq!(at("1\n\"ab"), 1);
    assert_eq!(at("1\n[1,"), 1);
    // A whole token is lexed before the parser refuses it: a string where a
    // separator belongs at its closing quote, a bad literal or number at
    // the delimiter after it.
    assert_eq!(at("0\n[\"a\" \"b\nc\"]\n"), 3);
    assert_eq!(at("0\n{\"a\" \"b\nc\"}\n"), 3);
    assert_eq!(at(&format!("0\n[{}1 \"ab\"]\n", " ".repeat(4090))), 2);
    assert_eq!(at(&format!("0\n{}truex\n", " ".repeat(4092))), 2);
    assert_eq!(at(&format!("0\n{}1x\n", " ".repeat(4093))), 2);
    // A fault inside a string is placed at its close, past an escaped
    // quote, or at the end when the string never closes.
    assert_eq!(at("0\n[\"a\tb\\\"c\n\"]\n"), 3);
    assert_eq!(at("0\n\"a\tb"), 1);
    // A value the splitter refused but jq's spellings accept is placed
    // where it starts.
    assert_eq!(parse_error_line(b"1\n2\n", 2, Seam::NONE, false), 2);
}

#[test]
fn test_count_newlines_matches_naive_around_chunk_boundaries_4160() {
    let naive = |b: &[u8]| b.iter().filter(|&&c| c == b'\n').count();
    for len in 0..=300usize {
        let none = vec![b'x'; len];
        let all = vec![b'\n'; len];
        let mixed: Vec<u8> = (0..len)
            .map(|i| if i % 7 == 3 { b'\n' } else { b'a' })
            .collect();
        for buf in [&none, &all, &mixed] {
            assert_eq!(count_newlines(buf), naive(buf), "len={len}");
            if len > 0 {
                assert_eq!(count_newlines(&buf[1..]), naive(&buf[1..]), "len={len} +1");
            }
        }
        assert_eq!(count_newlines(&all), len, "all-newline len={len}");
    }
}

/// #4160: resolving only some values' locations (the M2 fast path never
/// resolves one) must give each resolved value the line an eager call per
/// value gave, because the next resolution counts the bytes the skipped
/// values covered.
#[test]
fn test_value_locator_skipped_values_match_line_at_4160() {
    let bytes = b"1\n2\n{\n\"a\":1\n}\n3\n";
    let ends: Vec<usize> = find_json_values(bytes)
        .unwrap()
        .into_iter()
        .map(|(_, end)| end)
        .collect();
    for mask in 0..(1u32 << ends.len()) {
        let locator = ValueLocator::new(bytes, Some("f.json"), None, Seam::NONE);
        for (i, &end) in ends.iter().enumerate() {
            if mask & (1 << i) == 0 {
                continue;
            }
            let at = locator.at(end);
            assert_eq!(at.line, Some(line_at(bytes, end)), "mask={mask} end={end}");
            assert_eq!(at.file.as_deref(), Some("f.json"));
        }
    }
}

/// #4160: a slurped array names the last source's EOF line whatever the
/// synthesized buffer holds (#1520), and never touches the counter.
#[test]
fn test_value_locator_slurp_uses_eof_line_4160() {
    let locator = ValueLocator::new(b"[1,\n2]", None, Some(9), Seam::NONE);
    assert_eq!(locator.at(7).line, Some(9));
}

/// #4178: a `LazyLocation` counts nothing until it is read, resolves to
/// what `line_at` gives for its value however many earlier values were
/// never read, and keeps that answer for every later read of the same
/// value.
#[test]
fn test_lazy_location_resolves_on_first_read_only_4178() {
    let bytes = b"1\n2\n{\n\"a\":1\n}\n3\n";
    let ends: Vec<usize> = find_json_values(bytes)
        .unwrap()
        .into_iter()
        .map(|(_, end)| end)
        .collect();
    for mask in 0..(1u32 << ends.len()) {
        let locator = ValueLocator::new(bytes, Some("f.json"), None, Seam::NONE);
        let mut counted = 0;
        for (i, &end) in ends.iter().enumerate() {
            let at = LazyLocation::new(&locator, end);
            if mask & (1 << i) == 0 {
                // Dropped unread: the counter must not have moved.
                assert_eq!(locator.counter.borrow().pos, counted, "mask={mask} i={i}");
                continue;
            }
            assert_eq!(locator.counter.borrow().pos, counted, "read is lazy");
            let first = at.get().clone();
            assert_eq!(
                first.line,
                Some(line_at(bytes, end)),
                "mask={mask} end={end}"
            );
            assert_eq!(first.file.as_deref(), Some("f.json"));
            // To the byte that completes the value (#4308): a container's
            // closing byte, a number's following byte.
            counted = if matches!(bytes[end - 1], b'"' | b']' | b'}') {
                end - 1
            } else {
                end
            };
            assert_eq!(
                locator.counter.borrow().pos,
                counted,
                "read counts to the completion"
            );
            // A second read is the memoised answer, not a second count.
            assert_eq!(at.get().line, first.line);
            assert_eq!(locator.counter.borrow().pos, counted);
        }
    }
}

/// #4178: a slurped value's `LazyLocation` names the EOF line (#1520) and
/// never touches the counter.
#[test]
fn test_lazy_location_slurp_uses_eof_line_4178() {
    let locator = ValueLocator::new(b"[1,\n2]", None, Some(9), Seam::NONE);
    let at = LazyLocation::new(&locator, 7);
    assert_eq!(at.get().line, Some(9));
    assert_eq!(locator.counter.borrow().pos, 0);
}

#[test]
fn test_trim_ascii_ws() {
    assert_eq!(trim_ascii_ws(b"  x  "), b"x");
    assert_eq!(trim_ascii_ws(b"abc"), b"abc");
    assert_eq!(trim_ascii_ws(b"\t\n false \r\n"), b"false");
    assert_eq!(trim_ascii_ws(b"   "), b"");
    assert_eq!(trim_ascii_ws(b""), b"");
}

#[test]
fn test_identity_exit_status_value() {
    // Only the bare `null`/`false` literals (ignoring surrounding
    // whitespace) are falsy on the identity fast path.
    assert_eq!(identity_exit_status_value(b"null"), OwnedValue::Null);
    assert_eq!(identity_exit_status_value(b"  null\n"), OwnedValue::Null);
    assert_eq!(
        identity_exit_status_value(b"false"),
        OwnedValue::Bool(false)
    );
    assert_eq!(identity_exit_status_value(b"true"), OwnedValue::Bool(true));
    assert_eq!(identity_exit_status_value(b"0"), OwnedValue::Bool(true));
    // Quoted strings are truthy, not the falsy literals.
    assert_eq!(
        identity_exit_status_value(b"\"false\""),
        OwnedValue::Bool(true)
    );
}

/// #5654: only the four bytes jq's lexer skips are trimmed, and nothing at all is not `null`.
#[test]
fn parse_json_value_trims_json_whitespace_only_5654() {
    for ok in [" 1 ", "\t\r\n1\r\n", "\u{feff}1", "\u{feff} 1"] {
        assert_eq!(parse_json_value(ok).unwrap().to_json(), "1", "{ok:?}");
    }
    for refused in [
        "",
        " ",
        "\n",
        "\u{c}",
        "1\u{c}",
        "\u{b}1",
        "1\u{a0}",
        "\u{2003}1",
        "\u{feff}",
        "\u{feff} ",
    ] {
        assert!(parse_json_value(refused).is_err(), "{refused:?}");
    }
}

#[test]
fn parse_json_stream_and_its_prefix_trim_the_same_whitespace_5654() {
    for text in [
        " [1] [2]\r\n",
        "\u{c}1",
        "1\u{b}",
        "1\u{a0}",
        "\u{2003}[1]",
        "  \n",
        "",
    ] {
        let strict = parse_json_stream(text).ok().map(|values| values.len());
        let (prefix, error) = parse_json_stream_prefix(text, Some(StreamOrigin::ALONE));
        let by_prefix = error.is_none().then_some(prefix.len());
        assert_eq!(strict, by_prefix, "{text:?}");
    }
}

#[test]
fn test_parse_json_value() {
    assert!(matches!(
        parse_json_value("null").unwrap(),
        OwnedValue::Null
    ));
    assert!(matches!(
        parse_json_value("true").unwrap(),
        OwnedValue::Bool(true)
    ));
    // A whole number still round-trips its value (#1058: no longer a
    // bare `OwnedValue::Int` -- `parse_json_value` now goes through the
    // same fidelity-preserving semi-indexer as document input, which
    // always reconstructs `NumberLiteral` for valid number text).
    assert_eq!(parse_json_value("42").unwrap().to_json(), "42");
    assert!(matches!(
        parse_json_value("\"hello\"").unwrap(),
        OwnedValue::String(_)
    ));
}

/// #1058: `--argjson`/`--jsonargs`' number literals preserve their exact
/// source spelling, matching a filter-embedded literal (#1035) and a
/// document-sourced one -- previously lost via a `serde_json::Value`
/// round-trip through Rust's own `f64`/`i64` `Display`. Verified against
/// the pinned real `jq` binary, which also preserves these exactly.
#[test]
fn test_parse_json_value_preserves_number_literal_fidelity_1058() {
    assert_eq!(parse_json_value("1.500").unwrap().to_json(), "1.500");
    assert_eq!(parse_json_value("1e100").unwrap().to_json(), "1E+100");
    assert_eq!(
        parse_json_value(r#"{"a": 1.500, "b": [1e100, 2.0]}"#)
            .unwrap()
            .to_json(),
        r#"{"a":1.500,"b":[1E+100,2.0]}"#
    );
}

/// #1058 regression guard: preserving fidelity must not weaken the
/// existing strict-validation behavior (#284) -- trailing garbage after
/// a complete JSON value is still rejected, not silently truncated to
/// just the leading value the way `JsonIndex`'s own lenient semi-index
/// would accept on its own.
#[test]
fn test_parse_json_value_still_rejects_trailing_garbage_1058() {
    assert!(parse_json_value("42 garbage").is_err());
}

/// #2012: `--argjson`/`--jsonargs`' JSON parser accepts a lone low
/// surrogate escape and substitutes U+FFFD, matching real jq -- rather
/// than rejecting outright the way `serde_json`'s own validation gate
/// does on its own. Verified live against jq 1.7.1
/// (`jq -n --argjson x '"\udc00"' '$x'` => `"�"`, exit 0).
#[test]
fn test_parse_json_value_accepts_lone_low_surrogate_2012() {
    assert_eq!(
        parse_json_value(r#""\udc00""#).unwrap().to_json(),
        "\"\u{FFFD}\""
    );
    // Multiple lone low surrogates in the same value.
    assert_eq!(
        parse_json_value(r#""a\udc00b\udc01""#).unwrap().to_json(),
        "\"a\u{FFFD}b\u{FFFD}\""
    );
    // A valid surrogate pair still decodes to the real supplementary
    // character, not U+FFFD -- this retry must not clobber it.
    assert_eq!(
        parse_json_value(r#""𐀀""#).unwrap().to_json(),
        "\"\u{10000}\""
    );
    // Reached through an object value too, not just a bare string.
    assert_eq!(
        parse_json_value(r#"{"a":"\udc00"}"#).unwrap().to_json(),
        "{\"a\":\"\u{FFFD}\"}"
    );
}

/// #7881: plain text is read by the one-pass reader, which builds what the indexed route
/// builds for the same text; a text the reader declines gets the indexed route's answer, and
/// one that is not JSON is refused by it.
#[test]
fn parse_json_value_reads_plain_text_as_the_indexed_route_does_7881() {
    for text in [
        "0",
        "-0",
        "1.000",
        "1e1000",
        "-1E-400",
        "100000000000000000000",
        "0.10",
        "1.5e300",
        "true",
        "null",
        r#""a\u0000b""#,
        r#""😀""#,
        r#""é\n\"""#,
        "[]",
        "{}",
        r#"[1.0,1.00,{"a":[true,false,null,"x"]}]"#,
        r#"{"b":1,"a":{"c":[1.50,"\n"]}}"#,
        r#"[{"id":1,"k":"v"},{"id":2,"k":"w"},{"k":"x","id":3.0}]"#,
        "[ 1 ,\n2 ]",
    ] {
        let plain = jq::parse_plain(text).unwrap_or_else(|| panic!("declined {text:?}"));
        let indexed = parse_json_value_indexed(text).unwrap();
        assert_eq!(plain, indexed, "{text:?}");
        assert_eq!(plain.to_json(), indexed.to_json(), "{text:?}");
        let read = parse_json_value(&format!(" {text}\n")).unwrap();
        assert_eq!(read.to_json(), indexed.to_json(), "{text:?}");
    }
    for (text, json) in [
        ("007", "7"),
        (r#"{"a":1,"a":2.0}"#, r#"{"a":2.0}"#),
        (r#""\udc00""#, "\"\u{FFFD}\""),
        ("[nan]", "[null]"),
    ] {
        assert!(jq::parse_plain(text).is_none(), "{text:?}");
        assert_eq!(parse_json_value(text).unwrap().to_json(), json, "{text:?}");
    }
    for refused in ["[1,2", r#"{"a":1,}"#, "1 2", "nul", r#""\ud800""#, "[1]]"] {
        assert!(jq::parse_plain(refused).is_none(), "{refused:?}");
        assert!(parse_json_value(refused).is_err(), "{refused:?}");
    }
}

/// #2012 regression guard: a lone *high* surrogate must stay rejected
/// -- that's #2013's own (different-decoder) scope, not this fix's.
/// Verified live: `jq -n --argjson x '"\ud800"' '$x'` errors, exit 2.
#[test]
fn test_parse_json_value_still_rejects_lone_high_surrogate_2012() {
    assert!(parse_json_value(r#""\ud800""#).is_err());
}

/// #2012 code review: a value needing *both* the #1094 leading-zero
/// leniency and the #2012 lone-low-surrogate leniency at once must
/// still be accepted -- an earlier version of this fix tried each
/// normalization independently against the untouched original, so a
/// value needing both failed both retries and was wrongly rejected.
/// Verified live: `jq -n --argjson x '[007,"\udc00"]' '$x'` =>
/// `[7,"�"]`, exit 0.
#[test]
fn test_parse_json_value_composes_leading_zero_and_low_surrogate_fixes_2012() {
    assert_eq!(
        parse_json_value(r#"[007,"\udc00"]"#).unwrap().to_json(),
        "[7,\"\u{FFFD}\"]"
    );
    // Nested inside an object too, not just a top-level array.
    assert_eq!(
        parse_json_value(r#"{"a":007,"b":{"c":"\udc00"}}"#)
            .unwrap()
            .to_json(),
        "{\"a\":7,\"b\":{\"c\":\"\u{FFFD}\"}}"
    );
}

/// #4305: the open tail of a file is what jq would continue in the next one.
#[test]
fn open_tail_start_finds_what_the_next_file_continues_4305() {
    // A bare number or keyword at the very end is only ended by the next byte.
    assert_eq!(open_tail_start(b"1", false, Seam::NONE, false), Some(0));
    assert_eq!(
        open_tail_start(b"[1]\n2", false, Seam::NONE, false),
        Some(4)
    );
    assert_eq!(open_tail_start(b"true", false, Seam::NONE, false), Some(0));
    assert_eq!(open_tail_start(b"1.", false, Seam::NONE, false), Some(0));
    assert_eq!(open_tail_start(b"-", false, Seam::NONE, false), Some(0));
    assert_eq!(open_tail_start(b"tr", false, Seam::NONE, false), Some(0));
    // A truncated container or string, however much of it came before.
    assert_eq!(
        open_tail_start(b"{\"a\":", false, Seam::NONE, false),
        Some(0)
    );
    assert_eq!(
        open_tail_start(b"1 [1, {\"a\": [2", false, Seam::NONE, false),
        Some(2)
    );
    assert_eq!(
        open_tail_start(b"{\n  \"a\":\n", false, Seam::NONE, false),
        Some(0)
    );
    assert_eq!(open_tail_start(b"\"ab", false, Seam::NONE, false), Some(0));
    assert_eq!(
        open_tail_start(b"\"a\\\"", false, Seam::NONE, false),
        Some(0)
    );
    assert_eq!(
        open_tail_start(b"{\"a\":\"x}", false, Seam::NONE, false),
        Some(0)
    );
    // A whole value is not: a string, container, or a scalar a byte follows.
    assert_eq!(open_tail_start(b"\"ab\"", false, Seam::NONE, false), None);
    assert_eq!(
        open_tail_start(b"{\"a\":1}", false, Seam::NONE, false),
        None
    );
    assert_eq!(open_tail_start(b"[1]", false, Seam::NONE, false), None);
    assert_eq!(open_tail_start(b"1\n", false, Seam::NONE, false), None);
    assert_eq!(open_tail_start(b"1 ", false, Seam::NONE, false), None);
    assert_eq!(open_tail_start(b"", false, Seam::NONE, false), None);
    assert_eq!(open_tail_start(b"  \n", false, Seam::NONE, false), None);
    // A malformed byte no later file can repair stays where it is.
    assert_eq!(open_tail_start(b"1 } 2", false, Seam::NONE, false), None);
    // #4311: a program that resumes past a parse error searches on where jq
    // resumes, the read after the fault's, with the fault found by jq's
    // parser (`{1:2}` is one, though the splitter takes it).
    assert_eq!(open_tail_start(b"1 } 2", true, Seam::NONE, false), None);
    assert_eq!(open_tail_start(b"}\n2", true, Seam::NONE, false), Some(2));
    assert_eq!(open_tail_start(b"}\n[1,", true, Seam::NONE, false), Some(2));
    assert_eq!(
        open_tail_start(b"}\n{1:2} 12", true, Seam::NONE, false),
        None
    );
    assert_eq!(
        open_tail_start(b"}\n{1:2}\n12", true, Seam::NONE, false),
        Some(8)
    );
    assert_eq!(open_tail_start(b"1 ]\n", false, Seam::NONE, false), None);
}

/// #7750: the stitch carries the parser that read a file's open tail on to the next file, and
/// reads only that file's own bytes with it. It must cut every file as the scan of each file from
/// its front (`open_tail_start` alone, the stitch before #7750) cuts it, over texts with and
/// without faults cut at random bytes into two to six files.
#[test]
fn stitch_reading_on_from_the_carry_cuts_as_a_scan_from_the_front_7750() {
    fn from_scratch(raws: &mut [Vec<u8>], resumes: bool) -> Vec<Seam> {
        let mut seams = vec![Seam::NONE; raws.len()];
        let last = raws.len() - 1;
        let mut stitcher = SeamStitcher::default();
        for (index, raw) in raws.iter_mut().enumerate() {
            let carry = stitcher.take_carry(&mut seams[index]);
            if !carry.is_empty() {
                raw.splice(0..0, carry);
            }
            if index < last {
                if let Some(start) = open_tail_start(raw, resumes, seams[index].clone(), false) {
                    let tail = raw.split_off(start);
                    stitcher.move_tail(index, &mut seams[index], start, tail, raw, resumes);
                }
            }
        }
        seams
    }
    let pieces: [&[u8]; 16] = [
        b"[1,2,{\"a\":[3,\"s\\\"]\"]}]",
        b"{\"k\":\"\\u00e9\\ud83d\\ude00 x\"}",
        b"\"plain string with spaces\"",
        b"[[[[]]]]",
        b"12",
        b"true",
        b"\n",
        b" ",
        b"[x\"]",
        b"{\"a\",",
        b"{y",
        b"\"a\tb\"",
        b"[1 2]",
        b"\"\\ud83dX\"",
        b"}",
        b"\"\xc3\xa9\xff\"",
    ];
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for _ in 0..4000 {
        let mut text = Vec::new();
        for _ in 0..=next(8) {
            text.extend_from_slice(pieces[next(pieces.len())]);
        }
        let files = 2 + next(5);
        let mut cuts: Vec<usize> = (1..files).map(|_| next(text.len() + 1)).collect();
        cuts.sort_unstable();
        let mut raws = Vec::new();
        let mut from = 0;
        for cut in cuts.into_iter().chain([text.len()]) {
            raws.push(text[from..cut].to_vec());
            from = cut;
        }
        for resumes in [false, true] {
            let mut expected = raws.clone();
            let want = from_scratch(&mut expected, resumes);
            let mut got = raws.clone();
            let seams = stitch_json_file_seams(got.iter_mut(), resumes, false, &[]);
            assert_eq!(got, expected, "{text:?} cut as {raws:?}, resumes {resumes}");
            assert_eq!(seams, want, "{text:?} cut as {raws:?}, resumes {resumes}");
        }
    }
}

/// #4305: what [`token_runs_to_end`] calls cut off by the end of the file.
#[test]
fn token_runs_to_end_tells_a_cut_token_from_a_malformed_one_4305() {
    // Cut: an unclosed container (an escaped quote and a bracket in a string do not close
    // or open anything), an unclosed string, a bare token with no byte after it.
    for cut in [
        &b"{\"a\\\"b\":"[..],
        b"[1, \"]\"",
        b"[[1],",
        b"\"ab",
        b"\"a\\\"",
        b"-",
        b"1e",
        b"tru",
    ] {
        assert!(token_runs_to_end(cut));
    }
    // Not cut: balanced, over-closed, a closed string, a token a delimiter ends, nothing.
    for whole in [
        &b"{\"a\\\"b\":1}"[..],
        b"{}}",
        b"[1]]",
        b"\"ab\"",
        b"\"a\\\"b\"",
        b"1 ",
        b"1,",
        b"-e5]",
        b"",
        // #4352: a container that closes is complete, however malformed; what follows it
        // is another token's to judge.
        b"[1 2]\n\"a",
        b"{1:2} [",
        b"[1}\"a",
        b"{]\n[",
    ] {
        assert!(!token_runs_to_end(whole));
    }
}

/// #5291: only the front of the whole stream loses a BOM -- the first file with any bytes,
/// not every file -- and a partial or doubled one is left for the parser to refuse.
/// #5576: a slurped stream's fault is read again from its files, a file at a time, as the
/// default route reads them; a file that cannot be read again leaves the evaluator's wording.
#[test]
fn read_again_reads_regular_files_only_6628() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("f.json");
    std::fs::File::create(&file)
        .and_then(|mut f| f.write_all(b"[1]\n"))
        .expect("write");
    assert_eq!(read_again(&file).as_deref(), Some(&b"[1]\n"[..]));
    // A directory, a file that is not there, and a named pipe, which would wait for a writer
    // that is not coming, are none of them read again.
    assert_eq!(read_again(dir.path()), None);
    assert_eq!(read_again(&dir.path().join("gone.json")), None);
    #[cfg(unix)]
    {
        let fifo = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if made.is_ok_and(|status| status.success()) {
            assert_eq!(read_again(&fifo), None);
        }
    }
}

/// #7444: the null device reads again as empty, and a regular file read through a descriptor
/// whose offset is at its end is still read from its start, without moving that offset.
#[cfg(unix)]
#[test]
fn read_again_reads_dev_null_and_a_held_descriptors_file_7444() {
    use std::io::{Read, Seek, Write};
    use std::os::unix::io::AsRawFd;
    assert_eq!(
        read_again(Path::new("/dev/null")).as_deref(),
        Some(&b""[..])
    );
    let mut held = tempfile::tempfile().expect("temp file");
    held.write_all(b"{\"a\":[}").expect("write");
    let at_end = held.stream_position().expect("offset");
    let path = PathBuf::from(format!("/dev/fd/{}", held.as_raw_fd()));
    if path.exists() {
        assert_eq!(read_again(&path).as_deref(), Some(&b"{\"a\":[}"[..]));
    }
    assert_eq!(held.stream_position().expect("offset"), at_end);
    let mut rest = Vec::new();
    held.read_to_end(&mut rest).expect("read");
    assert_eq!(rest, b"", "the descriptor's offset did not move");
    // A character device other than the null device is still not read again.
    if Path::new("/dev/zero").exists() {
        assert_eq!(read_again(Path::new("/dev/zero")), None);
    }
}

#[test]
fn reread_stream_fault_reads_the_files_as_one_stream_5576() {
    use std::io::Write;
    let file = |body: &[u8]| {
        let mut f = tempfile::NamedTempFile::new().expect("temp file");
        f.write_all(body).expect("write");
        f
    };
    let paths = |files: &[&tempfile::NamedTempFile]| -> Vec<PathBuf> {
        files.iter().map(|f| f.path().to_path_buf()).collect()
    };
    let (a, b, c) = (file(b"1\n2\n"), file(b"3\n{\"a\":1,}\n"), file(b"4\n"));
    assert_eq!(
        reread_stream_fault(&paths(&[&a, &b, &c])).as_deref(),
        Some("Expected another key-value pair at line 4, column 8")
    );
    assert_eq!(reread_stream_fault(&paths(&[&a, &c])), None);
    // The BOM at the front of the stream is skipped; a later file's is a byte of the stream.
    let bom = file(b"\xef\xbb\xbf1\n");
    assert_eq!(reread_stream_fault(&paths(&[&bom])), None);
    assert!(reread_stream_fault(&paths(&[&a, &bom])).is_some());
    // An invalid byte is one column, as jq's parser counts the bytes it reads (#5964), which
    // is how the default route counts it.
    let bad = file(b"1\n[1,\xff,,2]\n");
    assert_eq!(
        reread_stream_fault(&paths(&[&bad])).as_deref(),
        Some("Invalid numeric literal at line 2, column 5")
    );
    // A file that is gone leaves no fault to name, even when an earlier file has one.
    let gone = PathBuf::from("/nonexistent-5576/gone.json");
    assert_eq!(reread_stream_fault(std::slice::from_ref(&gone)), None);
    assert_eq!(reread_stream_fault(&[gone, b.path().to_path_buf()]), None);
    assert_eq!(reread_stream_fault(&[]), None);
}

#[test]
fn strip_leading_json_bom_skips_it_once_at_the_stream_front_5291() {
    let stripped = |files: &[&[u8]]| -> Vec<Vec<u8>> {
        let mut raws: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        strip_leading_json_bom(raws.iter_mut());
        raws
    };
    assert_eq!(stripped(&[b"\xEF\xBB\xBF{}"]), vec![b"{}".to_vec()]);
    // An empty file ahead of it contributes nothing, so the BOM is still the stream's front.
    assert_eq!(
        stripped(&[b"", b"\xEF\xBB\xBF1"]),
        vec![b"".to_vec(), b"1".to_vec()]
    );
    // A BOM at the front of a later file is a byte inside the stream.
    assert_eq!(
        stripped(&[b"1", b"\xEF\xBB\xBF2"]),
        vec![b"1".to_vec(), b"\xEF\xBB\xBF2".to_vec()]
    );
    assert_eq!(
        stripped(&[b"\xEF\xBB\xBF\xEF\xBB\xBF1"]),
        vec![b"\xEF\xBB\xBF1".to_vec()]
    );
    assert_eq!(stripped(&[b"\xEF\xBB1"]), vec![b"\xEF\xBB1".to_vec()]);
    assert_eq!(stripped(&[b"\xEF\xBB\xBF"]), vec![b"".to_vec()]);
    assert_eq!(stripped(&[]), Vec::<Vec<u8>>::new());
}

/// #7454: a stream that ends inside the mark is empty; one that goes on, or whose mark is
/// already whole, keeps its bytes.
#[test]
fn strip_leading_json_bom_empties_a_stream_that_ends_inside_the_mark_7454() {
    let stripped = |files: &[&[u8]]| -> Vec<Vec<u8>> {
        let mut raws: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        strip_leading_json_bom(raws.iter_mut());
        raws
    };
    assert_eq!(stripped(&[b"\xEF"]), vec![b"".to_vec()]);
    assert_eq!(stripped(&[b"\xEF\xBB"]), vec![b"".to_vec()]);
    assert_eq!(
        stripped(&[b"", b"\xEF", b""]),
        vec![b"".to_vec(), b"".to_vec(), b"".to_vec()]
    );
    // Another file with bytes goes on from the mark: a fault, left for the parser to say.
    assert_eq!(
        stripped(&[b"\xEF", b"1"]),
        vec![b"\xEF".to_vec(), b"1".to_vec()]
    );
    // A stray byte of the mark after a whole one is no mark.
    assert_eq!(stripped(&[b"\xEF\xBB\xBF\xEF"]), vec![b"\xEF".to_vec()]);
    // A mark that breaks off, and a first byte that is not one, are left alone.
    assert_eq!(stripped(&[b"\xEF\n"]), vec![b"\xEF\n".to_vec()]);
    assert_eq!(stripped(&[b"\xBB"]), vec![b"\xBB".to_vec()]);
}

/// #4305: the tail moves onto the next file, through an empty one, and the last file
/// keeps whatever it ends with.
#[test]
fn stitch_json_file_seams_moves_the_open_tail_forward_4305() {
    let stitched = |files: &[&[u8]]| -> Vec<Vec<u8>> {
        let mut raws: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        stitch_json_file_seams(raws.iter_mut(), false, false, &[]);
        raws
    };
    assert_eq!(
        stitched(&[b"1", b"2\n"]),
        vec![b"".to_vec(), b"12\n".to_vec()]
    );
    assert_eq!(
        stitched(&[b"[0] {\"a\":", b"1}\n"]),
        vec![b"[0] ".to_vec(), b"{\"a\":1}\n".to_vec()]
    );
    assert_eq!(
        stitched(&[b"1", b"", b"2", b"3\n"]),
        vec![b"".to_vec(), b"".to_vec(), b"".to_vec(), b"123\n".to_vec()]
    );
    // The last file has no successor; whole values and whitespace move nothing.
    assert_eq!(
        stitched(&[b"1\n", b"2"]),
        vec![b"1\n".to_vec(), b"2".to_vec()]
    );
    assert_eq!(
        stitched(&[b"{}", b"2\n"]),
        vec![b"{}".to_vec(), b"2\n".to_vec()]
    );
    assert_eq!(
        stitched(&[b"1 ", b"2\n"]),
        vec![b"1 ".to_vec(), b"2\n".to_vec()]
    );
    assert_eq!(stitched(&[b"{\"a\":"]), vec![b"{\"a\":".to_vec()]);
    assert_eq!(stitched(&[]), Vec::<Vec<u8>>::new());
}

/// #4349: a fault in a value that also holds an invalid UTF-8 byte is placed as it is with a
/// valid byte of the same width there, since jq substitutes U+FFFD before it reads the string.
#[test]
fn parse_error_detection_places_a_fault_past_an_invalid_byte_4349() {
    for (invalid, valid) in [
        // a control character in the same string: detected at its closing quote
        (&b"\"\xffb\nc\" "[..], &b"\"xxb\nc\" "[..]),
        // a later token: detected where that token ends, not at the invalid byte
        (b"[\"a\xffb\" 1]", b"[\"axxb\" 1]"),
        (b"{\"k\xff\": 1 2}", b"{\"kxx\": 1 2}"),
    ] {
        // The invalid byte is one byte and the stand-in two, so compare as offsets from the
        // value's end, which the fault shares.
        let from_end = |bytes: &[u8]| bytes.len() - parse_error_detection(bytes, 0, false);
        assert_eq!(from_end(invalid), from_end(valid), "{invalid:?}");
    }
}

#[test]
fn lossy_source_counts_the_bytes_jq_read_5964() {
    let lossy_of = |original: &[u8]| {
        let (text, edits) =
            succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(original);
        (
            text.into_bytes(),
            LossySource::new(original.to_vec(), edits),
        )
    };
    // Two lone invalid bytes (one U+FFFD each) and a truncated three-byte lead (one for two).
    let original = b"a\xffb\xe2\x82c\x80 }".to_vec();
    let (text, lossy) = lossy_of(&original);
    // Every character boundary of the text maps to the matching byte of the original.
    assert_eq!(lossy.bytes(0..text.len()), original.as_slice());
    assert_eq!(lossy.bytes(0..1), &b"a"[..]);
    assert_eq!(lossy.bytes(1..4), &b"\xff"[..]);
    assert_eq!(lossy.bytes(4..5), &b"b"[..]);
    assert_eq!(lossy.bytes(5..8), &b"\xe2\x82"[..]);
    // Inside a U+FFFD, the offset is where the run starts.
    assert_eq!(lossy.bytes(2..2), &b""[..]);
    assert_eq!(lossy.bytes(1..2), &b""[..]);
    // The column counted over the bytes read, not the text.
    assert_eq!(advance_position((1, 0), &text), (1, text.len()));
    assert_eq!(
        advance_source((1, 0), &text, Some(&lossy), 0..text.len()),
        (1, original.len())
    );
    // Past a newline, the column restarts, and a U+FFFD that was in the input stays three.
    let original = b"\xff\n\xef\xbf\xbd\xff }".to_vec();
    let (text, lossy) = lossy_of(&original);
    assert_eq!(
        advance_source((1, 0), &text, Some(&lossy), 0..text.len()),
        (2, 6)
    );
    // Without a source, the text is what is counted.
    assert_eq!(advance_source((1, 0), &text, None, 0..4), (2, 0));
    // A run jq collapses or drops inside a string is one U+FFFD for the bytes it covered
    // (#5975): the lead byte takes the `A` with it, so two bytes are one character.
    let original = b"\"\xe1A\" }".to_vec();
    let (text, lossy) = lossy_of(&original);
    assert_eq!(text, "\"\u{fffd}\" }".as_bytes());
    assert_eq!(lossy.bytes(1..4), &b"\xe1A"[..]);
    assert_eq!(lossy.bytes(4..text.len()), &b"\" }"[..]);
    assert_eq!(
        advance_source((1, 0), &text, Some(&lossy), 0..text.len()),
        (1, original.len())
    );
    // A string rewritten whole (an escape had to be decoded to judge the lead byte) is one
    // edit: its end maps, and so does everything after it.
    let original = b"\"\xe1\\u0041\" }".to_vec();
    let (text, lossy) = lossy_of(&original);
    assert_eq!(text, "\"\u{fffd}\" }".as_bytes());
    assert_eq!(lossy.bytes(0..text.len()), original.as_slice());
    assert_eq!(lossy.bytes(4..text.len()), &b"\" }"[..]);
}

/// #4349: the substituted copy is mapped back to the original only when it differs from it by
/// one U+FFFD per invalid run; a fault past the byte is found at the matching original byte.
#[test]
fn fault_past_invalid_utf8_maps_back_one_for_one_4349() {
    // Nothing left to fault on once the byte is substituted.
    assert!(matches!(
        fault_past_invalid_utf8(b"\"a\xffb\""),
        Some(Ok(()))
    ));
    // The fault is the `1` after the string; its offset is in original bytes.
    let Some(Err(error)) = fault_past_invalid_utf8(b"[\"a\xffb\" 1]") else {
        panic!("a fault is expected");
    };
    assert_eq!(error.position.offset, 7);
    // An escape the copy re-spells (`\u0041` is `A`) or a run jq drops (`\xe1A`) is not
    // one-for-one: no mapping, so the raw fault stands.
    assert!(fault_past_invalid_utf8(b"[\"\\u0041\xff\" 1]").is_none());
    assert!(fault_past_invalid_utf8(b"[\"\xe1A\" 1]").is_none());
    // Outside a string too: the stray byte is substituted and the fault found after it.
    let Some(Err(error)) = fault_past_invalid_utf8(b"[1,\xff]") else {
        panic!("a fault is expected");
    };
    assert_eq!(error.position.offset, 3);
}

/// #5645: a number or literal in key position is met at the token after it, not at its own end.
#[test]
fn parse_error_detection_meets_a_non_string_key_at_the_next_token_5645() {
    // (document, the byte the fault is met at)
    for (bytes, at) in [
        // A string: its closing quote.
        (&b"{1\n\"k\":2}"[..], 5),
        // A number or literal: the delimiter that ends it, across any whitespace.
        (b"{1 \t\r\n 2 3", 8),
        (b"{\"a\":1,true\nnull\n", 16),
        // A structural byte: itself.
        (b"{1\n:2}", 3),
        (b"{1 ,", 3),
        (b"{1\n}", 3),
        // Nothing after it: the end of input.
        (b"{1", 2),
        (b"{1 \n", 4),
        // A malformed token is met at its own end, a bracket or a stray byte at itself.
        (b"{x\n2", 2),
        (b"{1x\n2", 3),
        (b"{\"a\":1,}", 7),
        (b"{:1}", 1),
    ] {
        for stream in [false, true] {
            assert_eq!(parse_error_detection(bytes, 0, stream), at, "{bytes:?}");
        }
    }
}

/// #5655: a container in key position is a value to the plain reader, met at the token after
/// it, and a bracket to `--stream`'s parser, refused where it opens.
#[test]
fn parse_error_detection_meets_a_container_key_per_reader_5655() {
    // (document, plain reader's byte, `--stream`'s byte)
    for (bytes, plain, stream) in [
        (&b"{[1]\n2"[..], 6, 1),
        (b"{{}\n\"k\"", 6, 1),
        (b"{\"a\":1,[1] \n\n,", 13, 7),
        // Nothing after the container: the end of input.
        (b"{[1]", 4, 1),
        (b"{[1] \n", 6, 1),
        // A fault inside the container is met before the container is a value.
        (b"{[1,x\n2", 5, 1),
        (b"{[1 2]\n3", 5, 1),
        (b"{[", 2, 1),
    ] {
        assert_eq!(parse_error_detection(bytes, 0, false), plain, "{bytes:?}");
        assert_eq!(parse_error_detection(bytes, 0, true), stream, "{bytes:?}");
    }
}

/// #7987: a container in key position is read by jq's parser from the value's first byte, where
/// the validator, read again from the inner bracket, stopped at its own depth limit: `{` then 256
/// `[` is refused at the last `[` (jq 1.7.1's `line 1, column 257`), and `{"a":{` then 255 `[` at
/// its last (`column 260`). `--stream`'s parser refuses the bracket where it opens.
#[test]
fn parse_error_detection_counts_the_depth_around_a_container_key_7987() {
    let deep = |front: &[u8], brackets: usize| [front, &vec![b'['; brackets]].concat();
    for (bytes, plain, stream) in [
        (deep(b"{", 256), 256, 1),
        (deep(b"{\"a\":{", 255), 259, 6),
        // A bracket short of the limit runs to the end of input (jq: `at EOF`), or is closed and
        // refused at the `}` (`Objects must consist of key:value pairs at line 1, column 512`).
        (deep(b"{", 255), 256, 1),
        (
            [deep(b"{", 255), vec![b']'; 255], b"}\n3".to_vec()].concat(),
            511,
            1,
        ),
    ] {
        assert_eq!(parse_error_detection(&bytes, 0, false), plain);
        assert_eq!(parse_error_detection(&bytes, 0, true), stream);
    }
}

/// #4335: an invalid UTF-8 byte inside a string is not a refusal, as jq substitutes U+FFFD for
/// it; one outside a string, or a value jq refuses for another reason, still is.
#[test]
fn span_is_refused_by_jq_judges_invalid_utf8_after_substitution_4335() {
    for accepted in [
        &b"\"\xff\""[..],
        b"[\"a\xe2\x82\", 1]",
        b"{\"k\xff\": \"v\xfe\"}",
        b"\"ok\"",
        b"1",
    ] {
        assert!(!span_is_refused_by_jq(accepted), "{accepted:?}");
    }
    for refused in [
        &b"[1 2]"[..],
        b"{1:2}",
        b"[\xff]",
        b"[\"a\xff\" 1]",
        b"\"a\\x\"",
    ] {
        assert!(span_is_refused_by_jq(refused), "{refused:?}");
    }
}

/// #4316: the stitch records what it moved, per file, for the line counters.
#[test]
fn stitch_json_file_seams_records_what_it_moved_4316() {
    let seams = |files: &[&[u8]]| -> Vec<Seam> {
        let mut raws: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        stitch_json_file_seams(raws.iter_mut(), false, false, &[])
    };
    let moved = |base, moved_len, moved_newline| Seam {
        base,
        moved_len,
        moved_newline,
        ..Seam::NONE
    };
    // Nothing open: nothing moved.
    assert_eq!(seams(&[b"1\n", b"2\n"]), vec![Seam::NONE, Seam::NONE]);
    assert_eq!(seams(&[]), Vec::<Seam>::new());
    // `[1,\n` moves, its newline at offset 3, and lands in front of `2]\n`.
    assert_eq!(
        seams(&[b"[1,\n", b"2]\n"]),
        vec![moved(0, 4, Some(3)), moved(4, 0, None)]
    );
    // The part of the tail that is the file's own: `1 ` stays, `[2,\n3,` moves.
    assert_eq!(
        seams(&[b"1 [2,\n3,", b"4]\n"]),
        vec![moved(0, 6, Some(3)), moved(6, 0, None)]
    );
    // A file that is only the tail hands it on again; what it carried in is the earlier
    // file's, so only its own bytes count as moved off it.
    assert_eq!(
        seams(&[b"[1,", b"\n", b"2]\n"]),
        vec![
            moved(0, 3, None),
            moved(3, 1, Some(0)),
            // ... which makes the bytes it hands on more than one file's (#4376): the first
            // file's three, then the second's one (#5936).
            Seam {
                earlier: Some(
                    [SeamPart {
                        end: 3,
                        lines: 0,
                        source: 0
                    }]
                    .into()
                ),
                // ... the second file's share is the last (#6004).
                prev_source: 1,
                ..moved(4, 0, None)
            }
        ]
    );
    // An empty file in between adds no bytes, so what it hands on is still one file's.
    assert_eq!(
        seams(&[b"1", b"", b"2\n"]),
        vec![moved(0, 1, None), moved(1, 0, None), moved(1, 0, None)]
    );
}

/// #4316: a parse error's line is in the file it is met in, whatever was moved onto it.
#[test]
fn parse_error_line_counts_the_file_as_read_4316() {
    // `[1,\n` moved onto `2 }\n`: the fault is on line 1 of the later file, 2 as stitched.
    let stitched = b"[1,\n2 }\n";
    assert_eq!(parse_error_line(stitched, 6, Seam::NONE, false), 2);
    assert_eq!(parse_error_line(stitched, 6, Seam::base(4), false), 1);
}

/// #4376: a fault met in the moved bytes resumes at the end of the previous file's read and
/// names that file's line; a fault from more than one file's bytes is in the share of the file it
/// is in (#5936), and a later fault is the counter's own.
#[test]
fn meet_fault_reads_the_moved_bytes_as_the_previous_files_4376() {
    // `[ "x\ny" ` (a raw newline in a string: met at its closing quote, offset 6) is the
    // previous file's, after two newlines of its own; `"a"` is this file's.
    let stitched = b"[ \"x\ny\" \"a\"\n";
    let seam = Seam {
        base: 8,
        prev_lines: 2,
        ..Seam::NONE
    };
    let mut counter = LineCounter::at_seam(stitched, seam);
    // The read holding the closing quote ends at the seam (no newline after it): line 2 + the
    // one newline inside the moved bytes.
    assert_eq!(meet_fault(&mut counter, stitched, 0, false), (6, 3, 8));
    // From two files, the same bytes split after `[ "x\n`: the fault is in the second
    // file's share, whose read ends where that file does (#5936) and whose lines are its own.
    let two_files = Seam {
        base: 8,
        prev_lines: 0,
        earlier: Some(
            [SeamPart {
                end: 5,
                lines: 2,
                source: 0,
            }]
            .into(),
        ),
        ..Seam::NONE
    };
    let mut counter = LineCounter::at_seam(stitched, two_files);
    assert_eq!(meet_fault(&mut counter, stitched, 0, false), (6, 0, 8));
    // ... and the first file's share, when the fault is in it (the same bytes, a newline
    // among them): its read ends at the end of that file.
    let early = b"[ \"x\ny\" \"a\"\n";
    let early_seam = Seam {
        base: 8,
        prev_lines: 0,
        earlier: Some(
            [SeamPart {
                end: 6,
                lines: 3,
                source: 0,
            }]
            .into(),
        ),
        ..Seam::NONE
    };
    let counter = LineCounter::at_seam(early, early_seam);
    assert_eq!(counter.moved_read(5), Some((4, 6)));
    // A value that completes in the moved bytes after a resume is on the previous file's line.
    let moved = Seam {
        base: 5,
        prev_lines: 2,
        ..Seam::NONE
    };
    let mut counter = LineCounter::at_seam(b"1\n2 [3", moved);
    assert_eq!(counter.read_end_line(1), 3);
}

/// #7934: a read of the bytes moved onto a file is counted in the bytes jq read, where a byte
/// the substitution replaced is one byte and not U+FFFD's three.
#[test]
fn moved_read_counts_the_bytes_jq_read_past_a_replacement_7934() {
    // The previous file's open tail: an invalid byte in a string, then a long run of white
    // space, with no line break; the byte at 4094 in the bytes as read ends jq's first read.
    let mut moved = b"[\"\x80\",".to_vec();
    moved.resize(4100, b' ');
    let (text, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&moved);
    let mut stitched = text.into_bytes();
    let base = stitched.len();
    stitched.extend_from_slice(b"1]\n");
    let mut original = moved.clone();
    original.extend_from_slice(b"1]\n");
    let seam = Seam { base, ..Seam::NONE };
    let lossy = LossySource::new(original, edits);
    // In the text that byte is at 4096, two bytes on for the replacement.
    let at = 4094 + 2;
    let by_text = LineCounter::at_seam(&stitched, seam.clone()).moved_read(at);
    assert_eq!(
        by_text,
        Some((0, base)),
        "counted over the text, the read runs on"
    );
    let by_bytes = LineCounter::at_seam(&stitched, seam)
        .reading(Some(&lossy))
        .moved_read(at);
    assert_eq!(
        by_bytes,
        Some((0, 4095 + 2)),
        "the first read ends after byte 4094"
    );
}

/// #4376: what the stitch records about where a file's moved bytes came from, and a bare run
/// as jq's lexer takes it.
#[test]
fn seams_record_the_previous_files_lines_and_a_chained_prefix_4376() {
    let seams = |files: &[&[u8]]| -> Vec<Seam> {
        let mut raws: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        stitch_json_file_seams(raws.iter_mut(), true, false, &[])
    };
    // Two newlines ahead of the tail `[1,` in the first file: jq has counted them.
    let one = seams(&[b"1\n2\n[1,", b"2]\n"]);
    assert_eq!(
        (one[1].base, one[1].prev_lines, one[1].earlier.is_some()),
        (3, 2, false)
    );
    // A file that is only the tail hands the bytes on, so each file's share of them is
    // recorded (#5936): the first file's `[1,` after its one newline, then `2,`.
    let chain = seams(&[b"1\n[1,", b"2,", b"3]\n"]);
    assert_eq!((chain[1].base, chain[1].earlier.is_some()), (3, false));
    assert_eq!((chain[2].base, chain[2].prev_lines), (5, 0));
    // Each share knows the file it came from (#6004): the first file's `[1,`, then the
    // second's `2,`.
    assert_eq!(chain[2].prev_source, 1);
    assert_eq!(
        chain[2].earlier.as_deref().map(|parts| parts[0].source),
        Some(0)
    );
    assert_eq!(chain[1].prev_source, 0);
    assert_eq!(
        chain[2].earlier.as_deref(),
        Some(
            &[SeamPart {
                end: 3,
                lines: 1,
                source: 0
            }][..]
        )
    );
    // The newlines ahead of the first file's share stay with it, and the second file's
    // share, all of its own bytes, has none ahead.
    let lines = seams(&[b"\n\n[1,\n", b"2,\n3,", b"4]\n"]);
    assert_eq!(
        lines[2].earlier.as_deref(),
        Some(
            &[SeamPart {
                end: 4,
                lines: 2,
                source: 0
            }][..]
        )
    );
    assert_eq!((lines[2].base, lines[2].prev_lines), (9, 0));
    // `\` is part of the run up to a boundary, and so is every byte after it.
    assert_eq!(token_end(b"\\ x", 0), 1);
    assert_eq!(token_end(b"a@b,c", 0), 3);
    assert_eq!(token_end(b"{x", 0), 0);
    // #7966: a NUL ends the run, and a NUL at `at` is met there.
    assert_eq!(token_end(b"12\0x ", 0), 2);
    assert_eq!(token_end(b"\0x ", 0), 0);
    assert_eq!(token_end(b"\"a\0\" ", 0), 3);
}

/// `seam` once `raw` has gone through the substitution, and the edits that made it.
fn substituted(
    seam: Seam,
    raw: &[u8],
) -> (Seam, Vec<succinctly::jq::utf8_document::SubstitutionEdit>) {
    let (_, edits) = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(raw);
    (seam.after_substitution(raw.len(), &edits), edits)
}

/// #5936: jq's substitution of an invalid byte for three moves where every share of the moved
/// bytes ends, not only the last.
#[test]
fn substitution_moves_the_end_of_each_share_5936() {
    // `[\xff,` is the first file's share, `\n\xffx` the second's.
    let seam = Seam {
        base: 6,
        prev_lines: 1,
        earlier: Some(
            [SeamPart {
                end: 3,
                lines: 0,
                source: 0,
            }]
            .into(),
        ),
        ..Seam::NONE
    };
    let (after, _) = substituted(seam, b"[\xff,\n\xffx");
    assert_eq!((after.base, after.prev_lines), (10, 1));
    assert_eq!(
        after.earlier.as_deref(),
        Some(
            &[SeamPart {
                end: 5,
                lines: 0,
                source: 0
            }][..]
        )
    );
    // One file's moved bytes have nothing earlier to move.
    let (one, _) = substituted(Seam::base(2), b"\xff1");
    assert_eq!((one.base, one.earlier), (4, None));
}

/// #5990: the end of a share of moved bytes is placed by the substitution of the whole file.
/// A character a share cuts and the file's own bytes complete is not a replacement, so the
/// share ends inside it; one nothing completes is, and the share ends after the replacement,
/// with its end in the bytes as read kept for the read that starts there.
#[test]
fn a_share_cut_through_a_replacement_keeps_its_end_in_the_bytes_as_read_5990() {
    let lossy = |raw: &[u8], edits| LossySource::new(raw.to_vec(), edits);
    // `\xe2\x82` is the share, `\xac"` completes the character: the text is `\u{20ac}"`.
    let (after, edits) = substituted(Seam::base(2), b"\xe2\x82\xac\"");
    assert_eq!(after.base, 2);
    let completed = lossy(b"\xe2\x82\xac\"", edits);
    assert_eq!(after.raw_start_inside_edit(0, 2, &completed), None);
    // `a\xe2` is the share and `\x82"` follows: `\xe2\x82` is one replacement across the seam.
    let (after, edits) = substituted(Seam::base(2), b"a\xe2\x82\"");
    assert_eq!(after.base, 4, "after the replacement, `a` and U+FFFD");
    assert_eq!(after.raw_ends.as_deref(), Some(&[2][..]));
    let cut = lossy(b"a\xe2\x82\"", edits);
    assert_eq!(after.raw_start_inside_edit(0, 4, &cut), Some(2));
    // Not when the read ends elsewhere.
    assert_eq!(after.raw_start_inside_edit(0, 3, &cut), None);
    // A character spread over three files: the shares end at 2, inside the replacement, and
    // at 3, at its end. Both are the same place in the text, where the second share is empty,
    // so a fault in the first share is the one whose read ends inside the replacement, and
    // one in the file's own bytes after them ends no share.
    let raw = b"[\xe2\x82]\xac\" 1";
    let seam = Seam {
        base: 3,
        earlier: Some(
            [SeamPart {
                end: 2,
                lines: 0,
                source: 0,
            }]
            .into(),
        ),
        ..Seam::NONE
    };
    let (after, edits) = substituted(seam, raw);
    let spread = lossy(raw, edits);
    assert_eq!(after.raw_ends.as_deref(), Some(&[2, 3][..]));
    assert_eq!(after.raw_start_inside_edit(1, after.base, &spread), Some(2));
    assert_eq!(
        after.raw_start_inside_edit(after.base, after.base, &spread),
        None
    );
}

/// #6004: a byte moved onto a file is named after the file it came from, whichever of several
/// the bytes were handed on through, and one of the file's own bytes after none.
#[test]
fn moved_source_names_the_file_a_byte_came_from_6004() {
    let seam = Seam {
        base: 6,
        prev_source: 2,
        earlier: Some(
            [
                SeamPart {
                    end: 1,
                    lines: 0,
                    source: 0,
                },
                SeamPart {
                    end: 3,
                    lines: 0,
                    source: 1,
                },
            ]
            .into(),
        ),
        ..Seam::NONE
    };
    let counter = LineCounter::at_seam(b"[\xe1\n1,2,x]", seam);
    assert_eq!(
        (0..8)
            .map(|at| counter.moved_source(at))
            .collect::<Vec<_>>(),
        [
            Some(0),
            Some(1),
            Some(1),
            Some(2),
            Some(2),
            Some(2),
            None,
            None
        ]
    );
}

/// #4316: a counter for a stitched file counts the file as it was on disk.
#[test]
fn line_counter_at_seam_counts_the_file_as_read_4316() {
    // `[1,\n` moved onto `2]\n`: the value completes on line 1 of the later file, not 2.
    let stitched = b"[1,\n2]\n";
    let mut counter = LineCounter::at_seam(stitched, Seam::base(4));
    assert_eq!(counter.read_end_line(stitched.len() - 1), 1);
    // The newline in the tail moved off a file is still in that file's last read.
    let kept = b"1 ";
    let moved = Seam {
        base: 0,
        moved_len: 4,
        moved_newline: Some(3),
        ..Seam::NONE
    };
    assert_eq!(
        LineCounter::at_seam(kept, moved.clone()).read_end_line(1),
        1
    );
    assert_eq!(LineCounter::new(kept).read_end_line(1), 0);
    // Without a newline in the moved bytes the read runs to their end, still no newline.
    let no_newline = Seam {
        moved_newline: None,
        ..moved
    };
    assert_eq!(LineCounter::at_seam(kept, no_newline).read_end_line(1), 0);
    // The 4095-byte read model sees the moved bytes too: a newline past the first read of
    // the file as it was on disk is not in the same read as the value.
    let value = b"1 ";
    let far = Seam {
        base: 0,
        moved_len: JQ_READER.read_len + 4,
        moved_newline: Some(JQ_READER.read_len + 2),
        ..Seam::NONE
    };
    assert_eq!(LineCounter::at_seam(value, far).read_end_line(1), 0);
}

/// #4316: the final-read arithmetic of [`EofTail`] is over the last file as jq read it,
/// without the bytes moved onto it.
#[test]
fn eof_tail_ignores_the_bytes_moved_onto_the_last_file_4316() {
    let tail = |files: &[&[u8]]| {
        let mut raws: Vec<Vec<u8>> = files.iter().map(|f| f.to_vec()).collect();
        let seams = stitch_json_file_seams(raws.iter_mut(), false, false, &[]);
        let sources: Vec<&[u8]> = raws.iter().map(Vec::as_slice).collect();
        let tail = EofTail::of(&sources, false, &seams, false);
        (!tail.unknown).then_some(tail.newlines)
    };
    // The moved `[1,\n` is the earlier file's newline, not the last file's.
    assert_eq!(tail(&[b"[1,\n", b"2]\n"]), Some(1));
    // A 4094-byte last file reads as one short read that completes the moved `1`.
    let blank = vec![b' '; 4094];
    assert_eq!(tail(&[b"1\n\n1", &blank]), None);
}

#[test]
fn split_json_values_keeps_the_prefix_before_a_failure_2961() {
    let bytes = b"1 [2] {\"a\":3} [4,";
    let (spans, error) = split_json_values(bytes);
    assert_eq!(spans, vec![(0, 1), (2, 5), (6, 13)]);
    assert_eq!(error, Some(14));
    assert_eq!(find_json_values(bytes), Err(14));

    let (spans, error) = split_json_values(b" 1 2 ");
    assert_eq!(spans, vec![(1, 2), (3, 4)]);
    assert_eq!(error, None);
}

/// #2847: the joined buffer `--slurp` indexes. Top-level values need no
/// separator in the source (`{}{}`), so the commas are the join's own, and
/// a file with no value in it contributes none.
#[test]
fn slurp_documents_joins_every_value_in_file_order_2847() {
    let join_with = |files: &[&str], validate: bool| {
        let raw = files.iter().map(|f| f.as_bytes().to_vec()).collect();
        match slurp_documents(raw, &[], &[], validate, &[]) {
            Ok(s) => Ok((
                String::from_utf8(s.combined).unwrap(),
                s.last_source,
                s.eof_line,
            )),
            Err(f) => Err(match f {
                SlurpFailure::Unsplittable(_) => "unsplittable",
                SlurpFailure::DepthLimit(_) => "depth",
                SlurpFailure::Validation(_) => "validation",
            }),
        }
    };
    let join = |files: &[&str]| join_with(files, false);
    assert_eq!(join(&[""]), Ok(("[]".into(), 0, 0)));
    assert_eq!(join(&["1\n", "2\n"]), Ok(("[1,2]".into(), 1, 1)));
    assert_eq!(
        join(&["{}{} 1\n", "", "[2]\n\n", ""]),
        Ok(("[{},{},1,[2]]".into(), 3, 0))
    );
    // The location is the last file's own newline count, not the total.
    assert_eq!(join(&["1\n\n\n", "2\n3"]), Ok(("[1,2,3]".into(), 1, 1)));
    // One file the splitter cannot delimit fails the whole stream, even
    // after clean ones.
    assert_eq!(join(&["1", "[1,"]), Err("unsplittable"));
    assert_eq!(join(&["1 }"]), Err("unsplittable"));
    // A document jq refuses for depth before the fault the splitter stops at (#5497).
    let open = "[".repeat(300);
    assert_eq!(join(&["1", &open]), Err("depth"));
    assert_eq!(join(&["[".repeat(100).as_str()]), Err("unsplittable"));

    // `--validate` rejects a file before it is split, even one the
    // splitter would have accepted, and a clean stream joins as before.
    assert_eq!(join_with(&["1", "{\"a\" 1}"], true), Err("validation"));
    assert_eq!(
        join_with(&["1", "{\"a\":1}"], true),
        Ok(("[1,{\"a\":1}]".into(), 1, 0))
    );
}

#[test]
fn parse_json_stream_prefix_stops_at_the_first_malformed_value_2961() {
    let show = |(values, error): (Vec<OwnedValue>, Option<EvalError>)| {
        (
            values.iter().map(OwnedValue::to_json).collect::<Vec<_>>(),
            error.map(|e| e.message),
        )
    };
    // A clean stream, including a leniency only the fallback accepts.
    assert_eq!(
        show(parse_json_stream_prefix(
            "1 007 \"x\"",
            Some(StreamOrigin::ALONE),
        )),
        (vec!["1".into(), "7".into(), "\"x\"".into()], None)
    );
    assert_eq!(
        show(parse_json_stream_prefix("  ", Some(StreamOrigin::ALONE),)),
        (vec![], None)
    );
    // A splitter failure: truncated, unterminated, unmatched.
    // #5555: worded as jq's parser words it.
    for (text, message) in [
        ("1 2 [3,", "Unfinished JSON term at EOF at line 1, column 7"),
        ("1 2 \"abc", "Unfinished string at EOF at line 1, column 8"),
        ("1 2 }", "Unmatched '}' at line 1, column 5"),
    ] {
        let (values, error) = show(parse_json_stream_prefix(text, Some(StreamOrigin::ALONE)));
        assert_eq!(values, vec!["1", "2"], "{text}");
        assert_eq!(error.as_deref(), Some(message), "{text}");
    }
    // Without an origin (`--stream`) the splitter's wording stands.
    let (_, error) = show(parse_json_stream_prefix("1 2 }", None));
    assert_eq!(error.as_deref(), Some("Invalid JSON text"));
    // A span the splitter accepts but the materializer rejects: the
    // prefix ends there, and nothing after it is kept.
    let (values, error) = show(parse_json_stream_prefix(
        "1 2 {invalid} 3",
        Some(StreamOrigin::ALONE),
    ));
    assert_eq!(values, vec!["1", "2"]);
    assert_eq!(
        error.as_deref(),
        Some("Invalid numeric literal at line 1, column 13")
    );
}

/// #6110: wherever the one-pass reader takes a stream it builds what the `serde_json` route
/// and the splitter's checked route build, value for value (the values themselves, and their
/// JSON text, which keeps a number's spelling), over generated streams: valid and mangled,
/// with repeated keys, escapes and number spellings.
#[test]
fn plain_stream_reader_agrees_with_the_checked_route_6110() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    fn gen(next: &mut impl FnMut() -> u64, depth: usize, out: &mut String) {
        match next() % if depth > 3 { 6 } else { 9 } {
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
                    "1.0",
                    "10.50",
                    "123456789012345678",
                    "9223372036854775808",
                    "1e999",
                    "0.1e1",
                    "007",
                    "1.",
                ];
                out.push_str(n[(next() % n.len() as u64) as usize]);
            }
            3..=5 => {
                let w = [
                    "",
                    "a",
                    "caf\u{e9}",
                    "\u{1f600}",
                    "a\\nb",
                    "q\\\"q",
                    "\\u0041",
                    "\\ud83d\\ude00",
                    "\\udc00",
                    "\\ud800",
                    "tab\\t",
                    "\\u0000",
                    "\\/",
                ];
                out.push('"');
                out.push_str(w[(next() % w.len() as u64) as usize]);
                out.push('"');
            }
            6 | 7 => {
                out.push('[');
                for i in 0..next() % 4 {
                    if i > 0 {
                        out.push(',');
                    }
                    gen(next, depth + 1, out);
                }
                out.push(']');
            }
            _ => {
                out.push('{');
                for i in 0..next() % 4 {
                    if i > 0 {
                        out.push(',');
                    }
                    let k = ["a", "b", "id", "a", "k\\u00e9", "x y", "\\u0000"];
                    out.push('"');
                    out.push_str(k[(next() % k.len() as u64) as usize]);
                    out.push_str("\":");
                    gen(next, depth + 1, out);
                }
                out.push('}');
            }
        }
    }
    let checked = |text: &str| -> Option<Vec<OwnedValue>> {
        let bytes = text.as_bytes();
        let (spans, error) = split_json_values(bytes);
        if error.is_some() {
            return None;
        }
        spans
            .into_iter()
            .map(|(start, end)| {
                stream_document_checked(&bytes[start..end], None, bytes, start).ok()
            })
            .collect()
    };
    let json = |values: &[OwnedValue]| values.iter().map(OwnedValue::to_json).collect::<Vec<_>>();
    let mut taken = 0;
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..=next() % 4 {
            gen(&mut next, 0, &mut text);
            text.push_str([" ", "\n", "  ", "\r\n", "", " "][(next() % 6) as usize]);
        }
        if next() % 11 == 0 {
            text.push_str(["x", ",", "]", "\u{c}"][(next() % 4) as usize]);
        }
        if let Some(fast) = jq::parse_plain_stream(&text) {
            taken += 1;
            let serde = parse_json_stream_serde(&text, None, text.as_bytes(), 0)
                .unwrap_or_else(|e| panic!("{text:?}: the serde route refuses it: {e}"));
            assert_eq!(fast, serde, "{text:?}");
            assert_eq!(json(&fast), json(&serde), "{text:?}");
            let checked = checked(&text).unwrap_or_else(|| panic!("{text:?}: checked route"));
            assert_eq!(fast, checked, "{text:?}");
            assert_eq!(json(&fast), json(&checked), "{text:?}");
        }
    }
    assert!(taken > 3_000, "the sweep must reach the reader: {taken}");
}

/// #5608: the strict route validates with `serde_json` (into `IgnoredAny`, which builds
/// nothing) and then materializes each span without walking its delimiters again, so it
/// must never be the route that accepts a stream whose delimiters are wrong, and for every
/// stream it does accept the values are the ones the checked route (the splitter's spans,
/// delimiter walk included) builds -- with and without an origin for the depth message.
#[test]
fn strict_stream_route_agrees_with_the_checked_route_5608() {
    let strict = |text: &str, origin: Option<StreamOrigin<'_>>| {
        parse_json_stream_serde(text, origin, text.as_bytes(), 0)
    };
    let checked = |text: &str, origin: Option<StreamOrigin<'_>>| -> Vec<String> {
        let bytes = text.as_bytes();
        let (spans, error) = split_json_values(bytes);
        assert!(error.is_none(), "{text:?}");
        spans
            .into_iter()
            .map(|(start, end)| {
                stream_document_checked(&bytes[start..end], origin, bytes, start)
                    .expect("the checked route accepts it")
                    .to_json()
            })
            .collect()
    };
    let valid = [
        "1",
        "1 2 3",
        "[1,2,3]",
        "{\"a\":1} {\"b\":[2,{\"c\":null}]}",
        "[] {} [[]] [{}] \"x\" true null",
        "[1.50,2e2,-0.0,100000000000000000000,0.1e1]",
        "{\"a\":{\"b\":{\"c\":[1,[2,[3]]]}}}",
        "\"\\u00e9\\ud83d\\ude00\" \"\\n\"",
        "[1][2]{\"a\":1}",
        "  [ 1 , 2 ]  \n\n { \"k\" : \"v\" }  ",
        // What `Value` turned down and `IgnoredAny` takes: a number outside `f64` and a lone
        // trailing surrogate escape. They used to reach the splitter's fallback and now stay
        // on the strict route; the values they build are the same either way. (A lone
        // *leading* surrogate, `\ud800`, is still refused here and still takes the fallback.)
        "1e999",
        "[1e999,-1e400,1e-999]",
        "\"\\udc00x\"",
        "{\"a\":\"\\udc00\"} 1e999",
        // Deep, but inside `serde_json`'s recursion limit.
        &format!("{}{}", "[".repeat(100), "]".repeat(100)),
    ];
    for origin in [None, Some(StreamOrigin::ALONE)] {
        for text in &valid {
            let values = strict(text, origin).unwrap_or_else(|e| panic!("{text:?}: {e}"));
            let strict_text: Vec<String> = values.iter().map(OwnedValue::to_json).collect();
            assert_eq!(strict_text, checked(text, origin), "{text:?}");
        }
    }
    // Every way a delimiter can be wrong is `serde_json`'s to refuse, so none of them reaches
    // the materializer that no longer looks.
    for text in [
        "[1 2]",
        "[1,]",
        "[,1]",
        "[1,,2]",
        "{\"a\" 1}",
        "{\"a\":1,}",
        "{\"a\":1 \"b\":2}",
        "{\"a\"::1}",
        "{,}",
        "[1}",
        "{\"a\":1]",
        "1 [1 2]",
        "[1] {\"a\" 1}",
        "[[1,2],[3 4]]",
    ] {
        assert!(
            strict(text, None).is_err(),
            "{text:?} must not take the strict route"
        );
    }
    // `IgnoredAny` skips a value iteratively, so unlike `Value` it has no recursion limit and
    // the strict route takes a document of any depth. The nesting ceiling is therefore the
    // materializer's own check ([`Delimiters::SerdeValidated`]): a document inside the ceiling
    // streams the same values as the checked route, and one past it is a clean error, not a
    // panic or a stack overflow.
    for depth in [129, 200, 255] {
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let values = strict(&text, None).unwrap_or_else(|e| panic!("{depth} levels: {e}"));
        let strict_text: Vec<String> = values.iter().map(OwnedValue::to_json).collect();
        assert_eq!(strict_text, checked(&text, None), "{depth} levels");
    }
    for depth in [257, 300, 20_000] {
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(
            strict(&text, None).is_err(),
            "{depth} levels must be refused, not panic"
        );
    }
}

#[test]
fn test_parse_json_stream() {
    let stream = r#"{"a":1} {"b":2} {"c":3}"#;
    let values = parse_json_stream(stream).unwrap();
    assert_eq!(values.len(), 3);
}

/// #1243: a leading-zero number token in a `--slurpfile`/`--slurp`
/// stream no longer errors outright -- `serde_json::Deserializer`
/// rejects it, but the fallback through `find_json_values` (which
/// already tolerates a leading zero, same as `#1094` established for
/// the primary document-input path) accepts it and materializes with
/// full source-spelling fidelity, matching real jq's own `7E+5`.
#[test]
fn test_parse_json_stream_tolerates_leading_zero_1243() {
    let values = parse_json_stream("007e5").unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].to_json(), "7E+5");
}

/// A leading zero anywhere in a multi-value stream is tolerated, not
/// just when it's the only value -- and every other value keeps its
/// own exact spelling untouched.
#[test]
fn test_parse_json_stream_tolerates_leading_zero_among_other_values_1243() {
    let values = parse_json_stream("42 007e5 \"hi\"").unwrap();
    assert_eq!(values.len(), 3);
    assert_eq!(values[0].to_json(), "42");
    assert_eq!(values[1].to_json(), "7E+5");
    assert_eq!(values[2].to_json(), "\"hi\"");
}

/// Control: genuinely malformed input (not just a leading zero) still
/// errors -- the fallback doesn't silently widen into general leniency.
#[test]
fn test_parse_json_stream_still_rejects_genuine_malformed_input_1243() {
    assert!(parse_json_stream("{invalid").is_err());
}

/// `build_seq_values` over string sources, wired the way `get_inputs`
/// wires it: the raw walk's value ranges (#3247), non-slurp.
fn seq_build(
    sources: &[(Option<usize>, String)],
    locations: &mut InputLocations,
) -> Vec<OwnedValue> {
    let raw: Vec<(Option<usize>, Vec<u8>)> = sources
        .iter()
        .map(|(idx, s)| (*idx, s.as_bytes().to_vec()))
        .collect();
    let walk = crate::cli::jq_seq_reader::walk_stream(&raw, false, &mut |_| {});
    build_seq_values(&raw, &walk.values, &walk.locations, locations, false)
}

/// One `--seq` stream's values, the way `get_inputs` builds them.
fn parse_seq(stream: &str) -> Vec<OwnedValue> {
    let mut locations = InputLocations::new(vec![None]);
    seq_build(&[(None, stream.to_string())], &mut locations)
}

/// The spellings a value prints in, so two values that print alike on every route compare
/// equal and a number kept as written (`1.50`) is told from one computed (`1.5`). A NaN gets an
/// identity of its own at every conversion (#3309), which the input-bridge spelling prints, so a
/// record holding one is compared in the two spellings that do not.
fn seq_record_prints(record: &str, value: &OwnedValue) -> Vec<String> {
    let mut prints = vec![value.to_json(), value.to_json_jq_preserve()];
    if !record.to_ascii_lowercase().contains("nan") {
        prints.push(value.to_json_input_bridge());
    }
    prints
}

/// #6620: a record the one-pass reader takes is the value the checked materializer builds, in
/// every spelling it prints in, and everything the reader declines is the materializer's alone.
#[test]
fn seq_record_plain_value_agrees_with_the_checked_materializer_6620() {
    let deep = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    // What the one-pass reader takes: plain RFC 8259 text, and nesting up to the 127 levels a
    // scalar can sit in under its 128-level limit.
    let mut plain_records: Vec<String> = [
        "1",
        "-0",
        "0.0",
        "1.50",
        "1e2",
        "1E+2",
        "1e400",
        "-1e400",
        "100000000000000000000",
        "9007199254740993",
        "0.1",
        "-12.5e-3",
        "true",
        "false",
        "null",
        r#""""#,
        r#""a""#,
        r#""\u00e9\ud83d\ude00""#,
        r#""\n\t\\\"\/""#,
        "\"caf\u{e9} \u{1f600}\"",
        "[]",
        "{}",
        "[1,2,3]",
        r#"{"a":1,"b":[true,null,{"c":"d"}]}"#,
        r#"{"a":1.50,"b":1.5}"#,
        r" [ 1 , 2 ] ",
        "\n\t{\"a\" : 1}\r\n",
        r#"{"b":1,"a":2,"c":3}"#,
        r#"{"":1}"#,
        r#"{"a\u0000b":1}"#,
        "[[],{},[[]],{\"a\":{}}]",
    ]
    .iter()
    .map(|r| (*r).to_string())
    .collect();
    for n in [1, 2, 64, 100, 127] {
        plain_records.push(deep(n));
    }
    // What it declines, for the materializer to decide as before: jq's leniencies, a repeated
    // key, any grammar error, an unterminated token and nesting past its limit.
    let mut declined_records: Vec<String> = [
        r#"{"a":1,"a":2}"#,
        "nan",
        "-nan",
        "NaN",
        "Infinity",
        "-Infinity",
        "[nan]",
        "01",
        "[01]",
        "1.",
        ".5",
        "+1",
        "[1,]",
        "{\"a\":1,}",
        "[1 2]",
        "{\"a\" 1}",
        "{\"a\":}",
        "tru",
        "nul",
        "\"abc",
        "\"a\u{1}b\"",
        "\"\\x\"",
        "\"\\ud800\"",
        "'x'",
        "[1]]",
        "{",
        "[",
        "",
    ]
    .iter()
    .map(|r| (*r).to_string())
    .collect();
    for n in [128, 129, 130, 200, 255, 256, 257] {
        declined_records.push(deep(n));
    }
    let records: Vec<String> = plain_records
        .iter()
        .chain(&declined_records)
        .cloned()
        .collect();
    let mut taken = 0;
    for record in &records {
        let bytes = record.as_bytes();
        let general = seq_record_general_value(bytes);
        match seq_record_plain_value(bytes) {
            Some(plain) => {
                taken += 1;
                let materialized = general.as_ref().unwrap_or_else(|| {
                    panic!("the reader took {record:?}, which the materializer refuses")
                });
                assert_eq!(
                    seq_record_prints(record, &plain),
                    seq_record_prints(record, materialized),
                    "{record:?}"
                );
            }
            None => {
                // The record's value is whatever the general route says, as before.
                let direct = seq_record_value(bytes, usize::MAX, 0, bytes.len());
                assert_eq!(
                    direct.as_ref().map(|v| seq_record_prints(record, v)),
                    general.as_ref().map(|v| seq_record_prints(record, v)),
                    "{record:?}"
                );
            }
        }
        // Through the one function both routes call, a record is its general value either way.
        assert_eq!(
            seq_record_value(bytes, usize::MAX, 0, bytes.len())
                .as_ref()
                .map(|v| seq_record_prints(record, v)),
            general.as_ref().map(|v| seq_record_prints(record, v)),
            "{record:?}"
        );
    }
    assert!(
        taken > 20,
        "the reader must take the plain records: {taken}"
    );
    // Invalid UTF-8 never reaches the reader: it is substituted first, as before.
    let raw = b"\"a\xffb\"";
    assert_eq!(
        seq_record_value(raw, 0, 0, raw.len()).map(|v| v.to_json()),
        Some("\"a\u{fffd}b\"".to_string())
    );
}

/// #1243: same leading-zero tolerance as `--slurpfile`/`--slurp` above,
/// for `--seq` (RFC 7464) -- previously silently dropped the whole
/// record (its own documented "ignore parse failures" fallback) instead
/// of accepting it the way real jq does.
#[test]
fn test_parse_json_seq_tolerates_leading_zero_1243() {
    let values: Vec<OwnedValue> = parse_seq("\x1E007e5\n");
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].to_json(), "7E+5");
}

/// Control: a genuinely malformed `--seq` record is still silently
/// dropped (RFC 7464's own documented behavior), not resurrected by the
/// leading-zero retry.
#[test]
fn test_parse_json_seq_still_drops_genuine_malformed_record_1243() {
    let values: Vec<OwnedValue> = parse_seq("\x1E{invalid\n\x1E5\n");
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].to_json(), "5");
}

/// #1267: the crate's own zero-allocation grammar validator has no
/// `f64`-range rejection, unlike `serde_json::Value` -- so swapping to
/// it for `--seq`'s per-record validation also fixed a real divergence
/// from real jq, not just a speed one. `1e400` no longer silently
/// drops as "unparseable"; it materializes with the same spelling
/// primary document input already produces for it.
#[test]
fn test_parse_json_seq_accepts_magnitude_overflowing_number_1267() {
    let values: Vec<OwnedValue> = parse_seq("\x1E1e400\n");
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].to_json(), "1E+400");
}

/// #1571: a record's opening RS byte and closing bytes can live in
/// different files -- `parse_json_seq` running once per file in
/// isolation drops both independently-malformed halves. `build_seq_values`
/// treats the whole file list as one continuous byte stream instead,
/// matching real jq's own `-s`/`--seq` reader.
#[test]
fn test_build_seq_values_reassembles_across_file_boundary_1571() {
    let raw_inputs = vec![
        (Some(0), "\x1E1\n\x1E{\"a\":\"unterminated ".to_string()),
        (Some(1), "str\"}\n".to_string()),
    ];
    let mut locations = InputLocations::new(vec![Some("f1".to_string()), Some("f2".to_string())]);
    let values = seq_build(&raw_inputs, &mut locations);
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].to_json(), "1");
    assert_eq!(values[1].to_json(), "{\"a\":\"unterminated str\"}");
    assert_eq!(locations.len(), 2, "one location per value, non-slurp");
    // `1` lives entirely in f1, on its own line 1 (matches real jq
    // 1.7.1's own `input_line_number` for this exact byte layout,
    // verified live); the reassembled record's own *end* falls in f2,
    // so it's attributed there -- matching #1568's own file-
    // attribution rule for a boundary-spanning record. Not just a
    // location count -- the actual file and line each value reports
    // (#1808 code review: a prior version only checked
    // `locations.len()`, missing that both values were silently
    // misattributed to the *last* file whenever a mismatch fired
    // anywhere in the whole stream).
    assert_eq!(locations.get(0).file.as_deref(), Some("f1"));
    assert_eq!(locations.get(0).line, Some(1));
    assert_eq!(locations.get(1).file.as_deref(), Some("f2"));
    assert_eq!(locations.get(1).line, Some(1));
}

/// #1808 code review: a malformed record anywhere in the multi-file
/// stream must not degrade *other* files' own precise locations --
/// only the earlier design (reconciling two separately-scanned
/// end/value lists by comparing counts) had this failure mode, and it
/// applied to the *whole* stream on any single drop, not just the
/// offending file. `f1` has a real value followed by a malformed
/// record; `f2`'s own value must still resolve to `f2`'s own line, not
/// silently fall back to `f1`'s.
#[test]
fn test_build_seq_values_malformed_record_does_not_misattribute_other_files_1808() {
    let raw_inputs = vec![
        (Some(0), "\x1E1\n\x1E{bad\n".to_string()),
        (Some(1), "\x1E2\n".to_string()),
    ];
    let mut locations = InputLocations::new(vec![Some("f1".to_string()), Some("f2".to_string())]);
    let values = seq_build(&raw_inputs, &mut locations);
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].to_json(), "1");
    assert_eq!(values[1].to_json(), "2");
    assert_eq!(locations.get(0).file.as_deref(), Some("f1"));
    assert_eq!(locations.get(0).line, Some(1));
    assert_eq!(
        locations.get(1).file.as_deref(),
        Some("f2"),
        "f2's own value must not be misattributed to f1 just because f1 dropped a record"
    );
    assert_eq!(locations.get(1).line, Some(1));
}

/// A record spanning three files, not just two.
#[test]
fn test_build_seq_values_reassembles_across_three_files_1571() {
    let raw_inputs = vec![
        (Some(0), "\x1E1\n\x1E{\"a\":\"unter".to_string()),
        (Some(1), "minated ".to_string()),
        (Some(2), "str\"}\n\x1E9\n".to_string()),
    ];
    let mut locations = InputLocations::new(vec![
        Some("f1".to_string()),
        Some("f2".to_string()),
        Some("f3".to_string()),
    ]);
    let values = seq_build(&raw_inputs, &mut locations);
    assert_eq!(values.len(), 3);
    assert_eq!(values[0].to_json(), "1");
    assert_eq!(values[1].to_json(), "{\"a\":\"unterminated str\"}");
    assert_eq!(values[2].to_json(), "9");
}

/// Control: a record genuinely malformed on its own, not at a file
/// boundary, must still be dropped -- reassembly must not paper over
/// real malformation just because multiple files are involved.
#[test]
fn test_build_seq_values_still_drops_genuinely_malformed_record_1571() {
    let raw_inputs = vec![(Some(0), "\x1E1\n\x1E{invalid\n\x1E3\n".to_string())];
    let mut locations = InputLocations::new(vec![Some("f1".to_string())]);
    let values = seq_build(&raw_inputs, &mut locations);
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].to_json(), "1");
    assert_eq!(values[1].to_json(), "3");
}

/// #4303: where jq's marker settles once input runs out. Each row's
/// expectation is jq 1.7.1's own (`-n '[inputs] | error("y")'`): `None`
/// is `<unknown>`, `Some(n)` the last source at line `n`.
#[test]
fn test_eof_tail_models_jqs_final_read_4303() {
    let at = |sources: &[&[u8]], raw: bool| {
        let tail = EofTail::of(sources, raw, &[], false);
        (!tail.unknown).then_some(tail.newlines)
    };
    let spaces = |n: usize| " ".repeat(n);
    for (sources, expected) in [
        (vec![&b"1\n2\n3\n"[..]], Some(3)),
        (vec![b"1\n2\n3"], None),
        (vec![b"3\n\n"], Some(2)),
        (vec![b"1 2 3 \n "], Some(1)),
        (vec![b"1 2 3 "], None),
        (vec![b"[1]"], None),
        (vec![b"\"a\"  "], None),
        (vec![b""], Some(0)),
        (vec![b" "], Some(0)),
        (vec![b"\n"], Some(1)),
        // Across sources: a bare token completed by the next source.
        (vec![b"1", b" "], None),
        (vec![b"1", b""], None),
        (vec![b"1", b"", b""], None),
        (vec![b"1", b"\n"], Some(1)),
        (vec![b"2\n", b" "], Some(0)),
        (vec![b"[1]", b""], Some(0)),
        (vec![b"1", b" ", b""], Some(0)),
    ] {
        assert_eq!(at(&sources, false), expected, "{sources:?}");
    }
    // The 4095-byte read: a value completed in a full read leaves an empty
    // final one; a bare token at the very end completes at the end.
    let one_then = |n: usize| format!("1{}", spaces(n));
    let then_one = |n: usize| format!("{}1", spaces(n));
    for (text, expected) in [
        (one_then(4093), None),
        (one_then(4094), Some(0)),
        (then_one(4094), None),
        (format!("{} ", then_one(4094)), None),
        (then_one(4094) + &spaces(4096), Some(0)),
        (format!("{}1", spaces(4095)), None),
        (format!("1\n{}2", spaces(5000)), None),
        (format!("1\n2{}", spaces(5000)), Some(1)),
    ] {
        let len = text.len();
        assert_eq!(at(&[text.as_bytes()], false), expected, "{len} bytes");
    }
    // No sources at all: nothing to complete.
    assert_eq!(at(&[], false), Some(0));
    assert_eq!(at(&[], true), Some(0));
    // `-R`: any byte after the last newline is a line the end completes.
    for (sources, expected) in [
        (vec![&b"a\nb"[..]], None),
        (vec![b"a\nb\n"], Some(2)),
        (vec![b"a\n "], None),
        (vec![b""], Some(0)),
        (vec![b"a", b""], None),
        (vec![b"a\n", b""], Some(0)),
    ] {
        assert_eq!(at(&sources, true), expected, "-R {sources:?}");
    }
}

/// #1192: `standard_json_to_jq_value` now surfaces a genuinely
/// undecodable top-level string as an `EvalError` instead of silently
/// substituting an empty string. Array/object children stay lazy
/// (`JqValue::Cursor`) here, so only a decode failure at the immediate
/// top level is caught by this function itself -- a nested one surfaces
/// later, if and when that child cursor is materialized.
///
/// No CLI-level regression test accompanies this: this function
/// converts a query *result*, not the input document, and every
/// ordinary top-level jq/yq expression tried against a document
/// containing this malformed byte sequence resolves its result through
/// `to_owned`/`cursor_to_owned` (`eval_generic.rs`/`lazy.rs`, unaffected
/// by this fix) before ever reaching here -- see
/// `test_owned_from_standard_json_errors_on_string_decode_failure_1192`
/// in `eval_generic.rs` for the full account of what was tried.
#[test]
fn test_standard_json_to_jq_value_errors_on_string_decode_failure_1192() {
    let json: &[u8] = b"\"\xff\xfe\"";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err = standard_json_to_jq_value(value, &cursor).unwrap_err();
    assert!(err.message.contains("invalid UTF-8"), "{err:?}");
}

/// #7332: only the last value of the run or of a window leaves its index in the slot, and the
/// next value gives it back before it builds its own, so a windowed run holds one at a time.
#[test]
fn run_index_leaves_only_the_last_value_of_a_window_in_the_slot_7332() {
    let mut held = None;
    let json: &[u8] = b"[1,2,3]";
    let plain = JsonIndex::build(json);

    let inner = RunIndex::build(json, &mut held, false);
    assert_eq!(inner.bp().len(), plain.bp().len());
    drop(inner);
    assert!(
        held.is_none(),
        "a value that is not the last leaves nothing"
    );

    drop(RunIndex::build(json, &mut held, true));
    assert!(held.is_some(), "the last value leaves its index");

    let next = RunIndex::build(json, &mut held, false);
    assert!(next.root(json).value().is_array());
    drop(next);
    assert!(held.is_none(), "the next value gave it back first");

    drop(RunIndex::build(json, &mut held, true));
    drop(RunIndex::build(json, &mut held, true));
    assert!(
        held.is_some(),
        "two windows' last values: one held, not two"
    );
}

/// #1192: an immediate object key that fails to decode now errors too,
/// instead of silently substituting an empty-string key -- which used
/// to collide multiple decode-failing keys together into one field.
#[test]
fn test_standard_json_to_jq_value_errors_on_object_key_decode_failure_1192() {
    let json: &[u8] = b"{\"\xff\xfe\": 1, \"b\": 2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err = standard_json_to_jq_value(value, &cursor).unwrap_err();
    assert_eq!(err.message, "invalid UTF-8 in string in object key");
    assert!(err.is_decode_failure(), "{err:?}");
}

/// #1192: the `Ok` side of `standard_json_to_jq_value`'s string arm and
/// its object-key handling -- the decode-*failure* tests above only
/// exercise the `Err` side of each.
#[test]
fn test_standard_json_to_jq_value_succeeds_on_valid_input_1192() {
    let json: &[u8] = b"\"hello\"";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let jq_value = standard_json_to_jq_value(value, &cursor).unwrap();
    assert!(matches!(jq_value, JqValue::String(s) if s == "hello"));

    let json: &[u8] = br#"{"a": 1, "b\u0063": 2}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let jq_value = standard_json_to_jq_value(value, &cursor).unwrap();
    let JqValue::Object(map) = jq_value else {
        panic!("expected an object");
    };
    assert_eq!(map.keys().collect::<Vec<_>>(), vec!["a", "bc"]);
}

/// #3034: `standard_json_to_jq_value`'s number arm decodes a reindex
/// bridge token to the float it stands for, rather than handing back the
/// raw span as `JqValue::RawNumber`.
///
/// No production call site builds this function's `cursor` over
/// `JsonIndex::build_reindex` today -- `evaluate_bytes_streaming`, the
/// only caller reachable from ordinary CLI usage, always indexes an
/// actual user document with the plain `JsonIndex::build` (see its own
/// doc comment), so a bridge token there is deliberately read back as
/// ordinary malformed text (`test_bridge_tokens_decode_only_under_the_
/// bridge_index_3034` in `src/json/light.rs` covers that half). This
/// pins the arm directly so it doesn't silently bit-rot if a future
/// caller does route bridge text through here.
#[test]
fn test_standard_json_to_jq_value_decodes_bridge_token_3034() {
    let token = OwnedValue::Float(f64::NAN).to_json_input_bridge();
    let json = format!("[{token}]");
    let bytes = json.as_bytes();
    let index = JsonIndex::build_reindex(bytes);
    let cursor = index.root(bytes).first_child().expect("one element");
    let jq_value = standard_json_to_jq_value(cursor.value(), &cursor).unwrap();
    assert!(
        matches!(jq_value, JqValue::Float(f) if f.is_nan()),
        "{token}"
    );
}

/// #1194: a key that isn't `StandardJson::String` at all (structurally
/// malformed, not a decode failure) raises instead of dropping the field.
///
/// Inverted from the drop this asserted when #1192 wrote it, in step with
/// `eval_generic.rs`'s `test_owned_from_standard_json_raises_on_malformed_key_1194`
/// -- these two are textually-similar copies of the same conversion, and a
/// fix that moved only one would leave the CLI and the evaluator
/// disagreeing about whether the document is valid.
#[test]
fn test_standard_json_to_jq_value_raises_on_malformed_key_1194() {
    let json: &[u8] = b"{123: 1, \"b\": 2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err =
        standard_json_to_jq_value(value, &cursor).expect_err("a bare numeric key is not JSON");
    assert!(
        err.message.contains("expected string key"),
        "message: {}",
        err.message
    );
}

/// #1194: an object whose children don't pair raises rather than
/// materializing as `{}`. The `unpaired_tail` half of the check above.
#[test]
fn test_standard_json_to_jq_value_raises_on_unpaired_field_1194() {
    let json: &[u8] = b"{invalid}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err =
        standard_json_to_jq_value(value, &cursor).expect_err("an unpaired member is not JSON");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

/// #1194: a top-level query *result* that is itself a bareword garbage
/// token (`StandardJson::Error`, not a decode failure) raises instead of
/// silently printing `null` -- the same class of fix as the malformed-key
/// and unpaired-field cases above, for the array/object match arm's own
/// fallthrough rather than either of their more specific checks. No
/// CLI-level test accompanies this for the same reason given on this
/// function's own doc comment: an ordinary `[xyz123] | to_entries`-style
/// filter resolves its result through `to_owned` (`eval_generic.rs`)
/// before it ever reaches this lazy `JqValue` conversion, so reaching
/// this exact arm needs a result cursor built directly, as below.
#[test]
fn test_standard_json_to_jq_value_raises_on_malformed_top_level_value_1194() {
    let json: &[u8] = b"xyz123";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err =
        standard_json_to_jq_value(value, &cursor).expect_err("a bareword is not a JSON value");
    assert!(!err.message.is_empty(), "{err:?}");
}

/// #2211 code review: this function's `Array`/`Object` arms never
/// validated *any* delimiter at all -- not even the older #1677
/// missing/doubled-comma-between-two-real-children check `print_json`'s
/// own array/object arms and `eval_generic::to_owned_cursor_at_depth`
/// already perform. `[1 2, 3]` is missing the comma between its first
/// two elements (three real elements: `1`, `2`, `3`); `{"a" 1, "b": 2}`
/// is missing the colon after its first key.
///
/// No CLI-level regression test accompanies either half of this, same
/// reasoning as this function's other unit-tested-only fixes above
/// (see e.g. `test_standard_json_to_jq_value_raises_on_malformed_top_
/// level_value_1194`'s own doc comment): whenever this function's
/// output is actually printed, `print_json`'s own independent,
/// pre-existing #1643/#1676 checks re-validate the same document
/// (confirmed live against the pre-fix binary via `git stash`) and mask
/// this function's own gap end-to-end -- calling this function
/// directly is the only way to exercise its own validation in
/// isolation.
#[test]
fn test_standard_json_to_jq_value_raises_on_missing_delimiter_between_array_elements_2211() {
    let json: &[u8] = b"[1 2, 3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err = standard_json_to_jq_value(value, &cursor)
        .expect_err("a missing comma between two real elements is not JSON");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

#[test]
fn test_standard_json_to_jq_value_raises_on_missing_delimiter_in_object_2211() {
    let json: &[u8] = b"{\"a\" 1, \"b\": 2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err = standard_json_to_jq_value(value, &cursor)
        .expect_err("a missing colon after a real key is not JSON");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

/// #2211: the sibling half of the object check above -- a missing comma
/// between two real *fields* (rather than a missing colon after one
/// key) is caught by the second field's own `key_cursor()` delimiter
/// check, not the first field's `value_cursor()` one.
#[test]
fn test_standard_json_to_jq_value_raises_on_missing_comma_between_object_fields_2211() {
    let json: &[u8] = b"{\"a\":1 \"b\":2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let err = standard_json_to_jq_value(value, &cursor)
        .expect_err("a missing comma between two real fields is not JSON");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );
}

/// #2211: well-formed multi-element arrays/objects are unaffected by
/// the new between-elements delimiter check above --
/// `test_standard_json_to_jq_value_succeeds_on_valid_input_1192`'s own
/// object case only has two well-formed fields; this exercises a
/// three-element well-formed array too, so the `is_first`/subsequent-
/// element branches of the new check both get a `true` answer pinned.
#[test]
fn test_standard_json_to_jq_value_wellformed_array_unaffected_2211() {
    let json: &[u8] = b"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let jq_value =
        standard_json_to_jq_value(value, &cursor).expect("a well-formed array must not raise");
    let JqValue::Array(items) = jq_value else {
        panic!("expected an array");
    };
    assert_eq!(items.len(), 3);
}

/// #1194: `MalformedJsonError` exists to be `downcast_ref`'d out of an
/// `anyhow::Error` in `run_jq`, which reads its inner `EvalError` and
/// never formats the wrapper. `Display` is still required by
/// `std::error::Error`, so pin that it renders the message rather than
/// something like `MalformedJsonError(..)` -- a future `anyhow` context
/// chain would print it.
#[test]
fn test_malformed_json_error_displays_its_message_1194() {
    let wrapped = MalformedJsonError::new(EvalError::new("Invalid JSON text: whatever"));
    assert_eq!(wrapped.to_string(), "Invalid JSON text: whatever");

    // And it survives the round trip `run_jq` actually performs.
    let boxed: anyhow::Error = wrapped.into();
    let recovered = boxed
        .downcast_ref::<MalformedJsonError>()
        .expect("run_jq recovers this by downcast");
    assert_eq!(
        recovered.to_eval_error().message,
        "Invalid JSON text: whatever"
    );
}

/// #1194: the defensive arm of `EvalError::malformed_json_text`.
///
/// It re-reads the document with the strict validator to name the error.
/// If the validator ever *disagrees* -- says the document is fine after a
/// swallow point has already fired -- the two layers have drifted apart,
/// and the right answer is still an error, not silence. Not reachable
/// through the CLI today, which is exactly why it is pinned here.
#[test]
fn test_malformed_json_text_still_errors_when_validator_disagrees_1194() {
    let err = EvalError::malformed_json_text(br#"{"a":1}"#);
    assert_eq!(err.message, "Invalid JSON text");

    // The normal arm, for contrast: the validator's own reason is used.
    let err = EvalError::malformed_json_text(b"{invalid}");
    assert!(
        err.message.contains("expected string key"),
        "message: {}",
        err.message
    );
}

/// #3009 corpus: every owned value shape whose printing could plausibly
/// differ between the rebuild route and the direct one.
///
/// Number spellings go through `parse_json_value` -- the `--argjson`
/// entry point -- rather than being hand-assembled as
/// `NumberLiteral(repr, text)` pairs. A hand-built pair can encode a
/// `(repr, text)` combination no evaluator would ever produce, which
/// would make the differential test below prove something about values
/// that cannot occur while missing ones that can. The spellings
/// themselves are lifted from the two suites that already pin them:
/// `test_argjson_accept_set_matches_jq_2052` and
/// `test_jq_number_spellings_every_input_path_2877`.
#[cfg(test)]
fn owned_print_corpus_3009() -> Vec<OwnedValue> {
    let mut out = vec![
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(-1),
        OwnedValue::Int(i64::MIN),
        OwnedValue::Int(i64::MAX),
        // Computed floats: no spelling of their own, which is exactly
        // how the evaluator hands a `Float` to the printer.
        OwnedValue::Float(0.0),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(1.0),
        OwnedValue::Float(0.1),
        OwnedValue::Float(1e17),
        OwnedValue::Float(1e18),
        OwnedValue::Float(f64::MAX),
        OwnedValue::Float(5e-324),
        // The three the `_2877` pins care about -- and the three
        // `stream.rs`'s owned writer gets wrong, which is why this
        // change could not simply reuse it.
        OwnedValue::Float(f64::INFINITY),
        OwnedValue::Float(f64::NEG_INFINITY),
        OwnedValue::Float(f64::NAN),
        OwnedValue::String(String::new().into()),
        OwnedValue::String("a".to_string().into()),
        OwnedValue::String("caf\u{e9}".to_string().into()),
        OwnedValue::String("\u{65e5}\u{672c}".to_string().into()),
        // Astral plane: a surrogate pair once `-a` escapes it.
        OwnedValue::String("\u{1f600}".to_string().into()),
        OwnedValue::String("\u{7f}".to_string().into()),
        // Drives `reject_raw_output0_nul` -- both writers must refuse
        // it identically under `--raw-output0`, not just print it the
        // same way.
        OwnedValue::String("a\0b".to_string().into()),
        // Must stay a quoted string, never become a number.
        OwnedValue::String("1e400".to_string().into()),
        OwnedValue::String("\"\\/\u{8}\u{c}\n\r\t".to_string().into()),
        OwnedValue::array_from(vec![]),
        OwnedValue::object_from([]),
        OwnedValue::array_from(vec![OwnedValue::Null]),
        OwnedValue::array_from(vec![OwnedValue::array_from(vec![OwnedValue::array_from(
            vec![],
        )])]),
        OwnedValue::object_from([("a".to_string(), OwnedValue::object_from([]))]),
        // Insertion order deliberately not sorted order, so `-S` has
        // something to reorder.
        OwnedValue::object_from([
            ("b".to_string(), OwnedValue::Int(1)),
            ("a".to_string(), OwnedValue::Int(2)),
            ("C".to_string(), OwnedValue::Int(3)),
        ]),
        OwnedValue::object_from([
            ("caf\u{e9}".to_string(), OwnedValue::Int(1)),
            ("with\"quote".to_string(), OwnedValue::Int(2)),
            ("with\u{7f}del".to_string(), OwnedValue::Int(3)),
        ]),
        // Exercises the `i > 0` comma logic at both ends of a long run.
        OwnedValue::array_from((0..100).map(OwnedValue::Int).collect::<Vec<_>>()),
    ];

    // Every C0 control on its own: the escape tables differ per control
    // and a single wrong byte here is a silent output change.
    for c in 0u8..0x20 {
        out.push(OwnedValue::String((c as char).to_string().into()));
    }

    for spelling in [
        "1e400",
        "-1e400",
        "1e400000000000",
        "1e999",
        "-1e999",
        "1e-999",
        ".5",
        "-.5",
        "1.e5",
        "1.E5",
        "007",
        "007e5",
        "00",
        "0099999999999999999999999",
        "1.500",
        ".0",
        "-0.0",
        "4e4",
        "1E+009",
        "9223372036854775808",
        "18446744073709551616",
        "99999999999999999",
        "2.7293109604053567083",
        "1.0",
        "123",
    ] {
        out.push(
            parse_json_value(spelling)
                .unwrap_or_else(|e| panic!("corpus spelling {spelling} must parse: {e}")),
        );
    }

    // One mixed tree, so the container arms are exercised over the
    // scalars above rather than only over `Int`s.
    let scalars = out.iter().take(24).cloned().collect::<Vec<_>>();
    out.push(OwnedValue::object_from([
        ("nested".to_string(), OwnedValue::array_from(scalars)),
        (
            "deep".to_string(),
            OwnedValue::array_from(vec![OwnedValue::object_from([(
                "k".to_string(),
                OwnedValue::array_from(vec![OwnedValue::Int(1)]),
            )])]),
        ),
    ]));
    out
}

/// #3009: every `OutputConfig` a printed record can actually be written
/// under.
///
/// `compact` and `indent_string` are varied *together* rather than as an
/// independent product, because only five of their combinations are
/// reachable from `OutputConfig::from_args`: `-c` gives `("", true)`,
/// `--indent 0` gives `("", false)`, and each remaining pretty spelling
/// gives its own indent with `compact` false.
#[cfg(test)]
fn owned_print_configs_3009() -> Vec<OutputConfig> {
    let mut configs = Vec::new();
    for (indent_string, compact) in [
        (String::new(), true),
        // `--indent 0`: an empty indent with `compact` false, which jq 1.8
        // prints with newlines and no indentation (#7605; #3155 had it
        // compact, as jq 1.7.1 did). Every printer reads `compact`, so this
        // shape is covered like any other.
        (String::new(), false),
        ("  ".to_string(), false),
        ("    ".to_string(), false),
        ("\t".to_string(), false),
    ] {
        for &(raw_flag, join_output, raw_output0) in &[
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            for &ascii_output in &[false, true] {
                for &color_output in &[false, true] {
                    for &sort_keys in &[false, true] {
                        for &seq in &[false, true] {
                            for &convention in
                                &[JsonConvention::JqCompat, JsonConvention::JqPreserveInput]
                            {
                                configs.push(OutputConfig {
                                    compact,
                                    // `from_args`' own derivation: `-j`
                                    // and `--raw-output0` imply `-r`.
                                    raw_output: raw_flag || join_output || raw_output0,
                                    join_output,
                                    raw_output0,
                                    ascii_output,
                                    color_output,
                                    color_scheme: ColorScheme::default(),
                                    sort_keys,
                                    indent_string: indent_string.clone(),
                                    // Flush timing only; cannot change a byte.
                                    unbuffered: false,
                                    seq,
                                    convention,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    configs
}

/// #3009: the flag spelling of an `OutputConfig`, for a failure message.
///
/// `OutputConfig` deliberately stays `Debug`-free in production (it holds
/// a `ColorScheme` that would have to grow a derive to suit a test), and
/// the flags as a user would have typed them localise a mismatch faster
/// than a struct dump would anyway.
#[cfg(test)]
fn describe_config_3009(config: &OutputConfig) -> String {
    let mut flags = Vec::new();
    if config.compact {
        flags.push("-c".to_string());
    } else {
        flags.push(format!("--indent {:?}", config.indent_string));
    }
    for (on, name) in [
        (config.raw_output, "-r"),
        (config.join_output, "-j"),
        (config.raw_output0, "--raw-output0"),
        (config.ascii_output, "-a"),
        (config.color_output, "-C"),
        (config.sort_keys, "-S"),
        (config.seq, "--seq"),
    ] {
        if on {
            flags.push(name.to_string());
        }
    }
    if config.convention.preserves_source_values() {
        flags.push("--preserve-input".to_string());
    }
    flags.join(" ")
}

/// #3009: `write_output_owned_value` must be byte-for-byte
/// indistinguishable from the route it replaces -- printing the same
/// value after `JqValue::try_from_owned` has rebuilt it.
///
/// This is the load-bearing test of the change. The whole justification
/// for skipping the rebuild is that it was pure churn, so the obligation
/// is *identity*, not "valid JSON": any difference at all is a
/// regression, whichever direction it points. `try_from_owned` therefore
/// stays in the crate as this test's oracle even after no CLI path calls
/// it for an owned result.
///
/// It goes in at the **writer** level rather than at `print_owned_json`
/// vs `print_json`, because `-r`/`-j`/`--raw-output0`, `--seq`'s record
/// separator, the `-a`-beats-`-r` override, the NUL rejection and the
/// terminator all live *above* the printer -- a printer-level test would
/// leave every one of them unproven, and those are exactly the paths
/// where the two writers' inputs differ in type (`Cow` vs `&str`).
///
/// Errors are compared too, not just bytes: `--raw-output0` on a
/// NUL-bearing string must fail on both routes with the same message,
/// and a route that "agrees" by erroring where the other succeeds is not
/// agreement.
///
/// **What this test cannot police**, recorded because it is not obvious
/// from the assertion: the two writers now *share*
/// `write_output_raw_prologue`, so a fault inside it changes both sides
/// identically and passes here. Negative-tested -- inverting #2662's
/// pre-override `--seq` keying leaves all 278 bin tests green. That
/// ordering is guarded instead by
/// `test_seq_separator_keys_on_pre_ascii_override_raw_shape_2662` in
/// `tests/jq_cli_tests.rs`, which does catch it. This test's subject is
/// the *body*: everything below the prologue, where the two routes
/// genuinely differ.
///
/// **`--indent 0` is covered.** The printers once disagreed about it:
/// two keyed compactness off `config.compact` and `format_json` off an
/// empty indent (#3155 settled it as compact, jq 1.7.1's output). jq 1.8
/// prints it with newlines and no indentation (jqlang/jq#3232), and all
/// three now read `compact` and follow it (#7605).
#[test]
fn write_output_owned_value_matches_rebuilt_route_3009() {
    let corpus = owned_print_corpus_3009();
    let configs = owned_print_configs_3009();
    for value in &corpus {
        let rebuilt = JqValue::<'_, Vec<u64>>::try_from_owned(value.clone())
            .expect("corpus values are all within the depth ceiling");
        for config in &configs {
            let mut direct = Vec::new();
            let direct_err = write_output_owned_value(&mut direct, value, config)
                .err()
                .map(|e| e.to_string());

            let mut via_rebuild = Vec::new();
            let rebuild_err =
                write_output_jq_value(&mut via_rebuild, &rebuilt, config, &mut Vec::new())
                    .err()
                    .map(|e| e.to_string());

            let flags = describe_config_3009(config);
            assert_eq!(
                direct_err, rebuild_err,
                "error mismatch for {value:?} under `{flags}`"
            );
            assert_eq!(
                String::from_utf8_lossy(&direct),
                String::from_utf8_lossy(&via_rebuild),
                "byte mismatch for {value:?} under `{flags}`"
            );

            // #5415: and `-C` through `print_json` and the block-wise
            // colorizer, rather than the materializing route.
            let mut streamed = Vec::new();
            let streamed_err = write_output_jq_value_colored(
                &mut streamed,
                &rebuilt,
                config,
                &mut Vec::new(),
                // As the caller sets it: never under `--preserve-input`.
                !config.convention.preserves_source_values(),
            )
            .err()
            .map(|e| e.to_string());
            assert_eq!(
                direct_err, streamed_err,
                "streamed error mismatch for {value:?} under `{flags}`"
            );
            assert_eq!(
                String::from_utf8_lossy(&direct),
                String::from_utf8_lossy(&streamed),
                "streamed byte mismatch for {value:?} under `{flags}`"
            );
        }
    }
}

/// #5415: a failing writer under `-C` is an error from the owned writer, mid-value or at the
/// end of it, for either convention.
#[test]
fn write_output_owned_value_reports_a_failing_writer_under_color_5415() {
    struct Failing(usize);
    impl Write for Failing {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0 < buf.len() {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.0 -= buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let big = OwnedValue::array_from((0..4000).map(OwnedValue::Int).collect());
    for config in owned_print_configs_3009() {
        if !config.color_output || config.sort_keys || config.ascii_output {
            continue;
        }
        // Fails on the first block, and with room for all of it but the last write.
        for room in [0, 30_000] {
            let mut out = Failing(room);
            assert!(write_output_owned_value(&mut out, &big, &config).is_err());
        }
        let mut out = Failing(usize::MAX);
        write_output_owned_value(&mut out, &OwnedValue::Int(1), &config).unwrap();
        out.flush().unwrap();
        let mut out = Failing(5);
        assert!(write_output_owned_value(&mut out, &OwnedValue::Int(1), &config).is_err());
    }
}

/// #5415: what `colored_stream_safe` vouches for, and what it hands back to
/// the materializing route.
#[test]
fn colored_stream_safe_vouches_only_for_what_the_streamers_match_5415() {
    let deep_ok = format!("{}1{}", "[".repeat(128), "]".repeat(128));
    let deep_not = format!("{}1{}", "[".repeat(129), "]".repeat(129));
    for (doc, want) in [
        (
            r#"{"a":[1,2.5e3,-0,true,false,null,"x\n\"\\\/\b\f\r\t\u00e9\u0000"]}"#,
            true,
        ),
        ("", true),
        ("[nul]", true),
        (r#"["nan","NaN","Infinity"]"#, true),
        (deep_ok.as_str(), true),
        (deep_not.as_str(), false),
        // An unpaired or paired surrogate escape, in a value or a key.
        (r#"{"a":"\ud800"}"#, false),
        (r#"["\uDC00"]"#, false),
        (r#"["\ud83d\ude00"]"#, false),
        (r#"{"\ud800":1}"#, false),
        // An escape the materializer refuses, or one cut short.
        (r#"["\q"]"#, false),
        (r#"["\u12"]"#, false),
        ("\"\\u12", false),
        (r#"["\uZZZZ"]"#, false),
        (r#"["\"#, false),
        (r#"["abc"#, false),
        // A word that is a number to jq.
        ("nan", false),
        ("[NaN]", false),
        ("[-nan]", false),
        ("[sNaN0]", false),
        ("[nAn]", false),
        ("[Infinity]", false),
        ("[infinity]", false),
        ("[-Infinity]", false),
        // A string's own closing quote after an escaped backslash.
        (r#"["\\", nan]"#, false),
        (r#"["\\"]"#, true),
    ] {
        assert_eq!(colored_stream_safe(doc.as_bytes()), want, "{doc:.60}");
    }
}

/// #3155: `write_output_owned_value` now also serves the
/// `-n`/`--slurp`/DSV-input route that used to be a separate
/// `write_output`, which formatted through `format_json` unconditionally
/// for every config and never took `print_owned_json`'s fast path. This
/// proves the fast branch matches that old, always-`format_json` route
/// byte-for-byte before trusting the merge of the two call sites -- the
/// same corpus/config sweep as the rebuilt-route test above, replicating
/// the old function's exact body (shared prologue, `format_json`, shared
/// terminator) as the oracle since the function itself no longer exists
/// to call directly.
#[test]
fn write_output_owned_value_matches_old_write_output_3155() {
    fn old_write_output<Out: Write>(
        out: &mut Out,
        value: &OwnedValue,
        config: &OutputConfig,
    ) -> Result<()> {
        let raw = owned_raw_str(value, config);
        // #6047: the one rule this route has gained since; `-C` is dropped for a string `-a` keeps quoted.
        let uncolored;
        let config = if drops_color_for_ascii_raw(&raw, config) {
            uncolored = config.without_color();
            &uncolored
        } else {
            config
        };
        if write_output_raw_prologue(out, raw, config)? {
            return Ok(());
        }
        out.write_all(format_json(value, config).as_bytes())?;
        write_terminator(out, config)?;
        Ok(())
    }

    let corpus = owned_print_corpus_3009();
    let configs = owned_print_configs_3009();
    for value in &corpus {
        for config in &configs {
            let mut direct = Vec::new();
            let direct_err = write_output_owned_value(&mut direct, value, config)
                .err()
                .map(|e| e.to_string());

            let mut via_old = Vec::new();
            let old_err = old_write_output(&mut via_old, value, config)
                .err()
                .map(|e| e.to_string());

            let flags = describe_config_3009(config);
            assert_eq!(
                direct_err, old_err,
                "error mismatch for {value:?} under `{flags}`"
            );
            assert_eq!(
                String::from_utf8_lossy(&direct),
                String::from_utf8_lossy(&via_old),
                "byte mismatch for {value:?} under `{flags}`"
            );
        }
    }
}

/// #3009, #5554: `print_owned_json` is the only bound on an over-deep owned value's output,
/// because the CLI no longer refuses one before writing: it stops at jq's print depth and writes
/// the marker, which is covered here directly (`test_partial_result_over_depth_value_reports_
/// cleanly_not_panic_1371` and `test_eager_over_depth_value_prints_cleanly_3155` pin the
/// CLI's side of it).
/// `print_json` writes jq's marker past the print depth too, plain or, for a formatter that
/// marks text about to be colored, as the kind's placeholder (#5497). A lazy value is never
/// that deep from the CLI: a construction above a document materializes it, so the owned
/// writer prints it, and this pins the branch directly.
#[test]
fn print_json_stops_at_print_depth_5497() {
    // 257 debug-build `print_json` frames outgrow a 2 MiB test thread; the CLI prints on its
    // evaluation thread, `EVAL_STACK_SIZE`.
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let config = owned_print_configs_3009()
                .into_iter()
                .find(|c| c.compact && !c.color_output && !c.sort_keys && !c.ascii_output)
                .expect("a plain compact config");
            let mut value: JqValue<'_, Vec<u64>> = JqValue::String("s".into());
            for _ in 0..=succinctly::jq::JQ_MAX_PRINT_DEPTH {
                value = JqValue::Array(vec![value]);
            }
            let print = |formatter: &dyn Fn(&mut Vec<u8>) -> Result<()>| {
                let mut out = Vec::new();
                formatter(&mut out).unwrap();
                String::from_utf8(out).unwrap()
            };
            let levels = succinctly::jq::JQ_MAX_PRINT_DEPTH + 1;
            let plain = print(&|out| {
                print_json(
                    out,
                    &value,
                    &JqCompatFormatter,
                    &config,
                    0,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    None,
                )
            });
            assert_eq!(
                plain,
                format!(
                    "{}{}{}",
                    "[".repeat(levels),
                    succinctly::jq::SKIPPED_TOO_DEEP,
                    "]".repeat(levels)
                )
            );
            let marked = print(&|out| {
                print_json(
                    out,
                    &value,
                    &NanMarkingFormatter(JqCompatFormatter),
                    &config,
                    0,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    None,
                )
            });
            assert_eq!(
                marked,
                format!("{}<s>{}", "[".repeat(levels), "]".repeat(levels))
            );
        })
        .expect("spawns")
        .join()
        .expect("passes");
}

/// #5764: the route `run_jq` picks. Every output comparison passes whichever route is picked,
/// so a branch edited to the wrong route would show up only as the 10-15% it cost.
#[test]
fn the_owned_route_is_chosen_per_input_kind_5764() {
    // (lazy events, raw line, eager slurped array)
    let rows = [
        ((true, false, false), OwnedRoute::Always),
        ((false, true, false), OwnedRoute::Always),
        ((false, false, true), OwnedRoute::WhereAnswered),
        ((false, false, false), OwnedRoute::Off),
        // A lazily walked event is never the slurped array; the first two win regardless.
        ((true, false, true), OwnedRoute::Always),
        ((false, true, true), OwnedRoute::Always),
    ];
    for ((events, line, slurped), want) in rows {
        assert!(
            owned_route_for(events, line, slurped) == want,
            "events {events}, line {line}, slurped array {slurped}"
        );
    }
}

/// #5764: a slurped `--stream` array takes the owned route only for a program the owned
/// evaluator answers without re-indexing, and reads its own index for any other, which is what
/// it did before #5744. Every route prints what the others do. The count must be able to
/// fail: `[limit(2;.[])]` builds no bridge document if `WhereAnswered` is read as `Always`.
#[test]
fn a_slurped_array_declines_to_its_own_index_when_no_door_answers_5764() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    let event = |key: &str, value: i64| {
        OwnedValue::array_from(vec![
            OwnedValue::array_from(vec![OwnedValue::String(key.into())]),
            OwnedValue::Int(value),
        ])
    };
    let input = OwnedValue::array_from(vec![
        event("a", 1),
        event("b", 2),
        OwnedValue::array_from(vec![OwnedValue::array_from(vec![OwnedValue::String(
            "b".into(),
        )])]),
    ]);
    let run = |filter: &str, route: OwnedRoute| -> (Vec<String>, usize) {
        let expr = jq::parse(filter).expect("parses");
        let before = bridge_docs::built();
        let mut outputs = Vec::new();
        let mut sink = ErrorSink::default();
        evaluate_input_streaming_via(
            &input,
            &expr,
            &EvalContext::default(),
            &ErrorAt::Fixed(InputLocation::unknown()),
            &mut sink,
            &config,
            route,
            &mut |_, value| {
                outputs.push(value.to_json());
                Ok(true)
            },
        )
        .expect("evaluates");
        (outputs, bridge_docs::built() - before)
    };
    // (program, bridge documents `WhereAnswered` builds: 0 where a door answers).
    let rows: [(&str, usize); 9] = [
        ("length", 0),
        (".[1]", 0),
        ("[limit(2;.[])]", 1),
        ("[.[]|select(length==2)]|length", 1),
        // #6122: `map` of static steps is a door, bare and as the first stage of a pipe;
        // multi-stage read doors (`map(.[0]|length)`) now answer directly as well.
        ("map(.[1])", 0),
        ("map(.[0][0])|unique", 0),
        ("map(.[0]|length)|unique", 0),
        // ... and a `map` whose body has no owned read door is still the index's.
        ("map(indices(\"a\"))|unique", 1),
        (".[]|select(length==2)", 0),
    ];
    for (filter, docs) in rows {
        let (want, off_docs) = run(filter, OwnedRoute::Off);
        assert_eq!(off_docs, 1, "{filter}: the old route builds its document");
        for route in [OwnedRoute::Always, OwnedRoute::WhereAnswered] {
            let (got, built) = run(filter, route);
            assert_eq!(got, want, "{filter}: outputs");
            if route == OwnedRoute::WhereAnswered {
                assert_eq!(built, docs, "{filter}: bridge documents built");
            }
        }
    }
}

/// #7425: a document no index can hold is read by [`unindexable_document_value`], which builds
/// what the indexed route builds for plain JSON, number spellings and string escapes included.
/// The reader takes any length, so documents of a few bytes stand in for ones of 4 GiB; which
/// route a length takes is `JsonIndex::can_index`'s, pinned at its boundary in `json::light`.
#[test]
fn a_document_no_index_holds_is_read_as_the_indexed_route_reads_it_7425() {
    let docs = [
        "[1,2.50,1e1000,-0,100000000000000000001,0.1e-2]",
        r#"{"a":{"b":[true,false,null]},"c":"\u00e9\n\t\"x\" \u20ac","d":{}}"#,
        r#"["a","b",[[],[{}]],{"k":[1,{"z":0}]}]"#,
        "\"just a string\"",
        "  42  ",
        &format!("{}{}", "[".repeat(100), "]".repeat(100)),
    ];
    for doc in docs {
        let indexed = json_bytes_to_owned_value_checked(doc.as_bytes()).expect("indexed");
        let read = unindexable_document_value(doc.as_bytes()).expect("read");
        assert_eq!(read.to_json(), indexed.to_json(), "{doc}");
        assert_eq!(read, indexed, "{doc}");
    }
}

/// #7425: what the index-free reader declines. A fault jq's parser meets, its depth limit
/// included, is the decode failure the indexed route gives a malformed document, so the lazy
/// route words it as jq's parse error; text jq reads that only the indexed route reads is a
/// resource limit, the recorded divergence.
#[test]
fn a_document_no_index_holds_is_refused_only_where_it_is_not_plain_7425() {
    let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    for malformed in [
        "{\"a\":tru}".to_string(),
        "[1,,2]".to_string(),
        "[\"\\q\"]".to_string(),
        r#"["\ud83d"]"#.to_string(),
        deep(10_001),
    ] {
        let error = unindexable_document_value(malformed.as_bytes()).expect_err("malformed");
        assert!(error.is_decode_failure(), "{malformed:.20}: {error:?}");
    }
    for unread in [
        r#"{"a":1,"a":2}"#.to_string(),
        // A lone low half: jq reads it as U+FFFD (a lone high half is a fault it reports).
        r#"["\udc00"]"#.to_string(),
        "[nan]".to_string(),
        "[007]".to_string(),
        deep(200),
    ] {
        assert!(
            json_bytes_to_owned_value_checked(unread.as_bytes()).is_ok(),
            "{unread:.20}: the indexed route reads it"
        );
        let error = unindexable_document_value(unread.as_bytes()).expect_err("not plain");
        assert!(error.is_resource_limit(), "{unread:.20}: {error:?}");
        assert_eq!(
            error.message,
            format!(
                "Cannot index a value of {} bytes: the index holds at most 2147483647 values, \
                     and the document is not plain JSON, which is all that is read without an \
                     index",
                unread.len()
            ),
            "{unread:.20}"
        );
    }
}

/// #7425: a document no index holds is evaluated on its tree, and prints what the indexed
/// route prints; one the reader refuses is reported, and nothing is printed for it.
#[test]
fn a_document_no_index_holds_prints_what_the_indexed_route_prints_7425() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    let doc = r#"{"a":[1,2.50,{"b":"x"}],"c":1e1000,"d":"\u00e9"}"#;
    let run = |bytes: &[u8], filter: &str, unindexed: bool| -> (Vec<String>, bool) {
        let expr = jq::parse(filter).expect("parses");
        let mut outputs = Vec::new();
        let mut sink = ErrorSink::default();
        let at = ErrorAt::Fixed(InputLocation::unknown());
        let mut on_value = |_: &mut ErrorSink, value: OwnedValue| {
            outputs.push(value.to_json());
            Ok(true)
        };
        if unindexed {
            evaluate_unindexable_document(
                bytes,
                &expr,
                &EvalContext::default(),
                &at,
                &mut sink,
                &config,
                &mut on_value,
            )
        } else {
            let input = json_bytes_to_owned_value_checked(bytes).expect("indexed");
            evaluate_input_streaming(
                &input,
                &expr,
                &EvalContext::default(),
                &at,
                &mut sink,
                &config,
                &mut on_value,
            )
        }
        .expect("evaluates");
        (outputs, sink.hit())
    };
    for filter in [
        ".",
        "length",
        ".a[]",
        "[.a[] | numbers] | add",
        ".c, .d",
        "keys",
        "to_entries | map(.key)",
        "[paths]",
        "tojson",
        ".a[1] | tostring",
        "[limit(2; .a[])]",
        ".a | map(type)",
        "error(\"boom\")",
        "{x: .a[2].b} | .x",
        "with_entries(.value |= type)",
    ] {
        let want = run(doc.as_bytes(), filter, false);
        assert_eq!(run(doc.as_bytes(), filter, true), want, "{filter}");
    }
    // Refused: reported, and the program never runs.
    let (outputs, hit) = run(br#"{"a":1,"a":2}"#, "1", true);
    assert_eq!((outputs.len(), hit), (0, true));
}

/// #6620: the route of a record the main loop pops. Every output comparison passes whichever
/// route is picked, so a branch edited to the wrong route would show up only as the 30-40% a
/// `--seq` stream with a diagnostic loses for a program the door answers.
#[test]
fn a_popped_seq_record_takes_the_owned_door_where_answered_6620() {
    use clap::Parser;
    let route = |argv: &[&str], door: &DoorMemory| {
        let mut full = vec!["jq"];
        full.extend_from_slice(argv);
        queue_record_route(&JqCommand::try_parse_from(full).unwrap(), door)
    };
    let open = DoorMemory::default();
    let mut closed = DoorMemory::default();
    for _ in 0..DOOR_DECLINES_BEFORE_CLOSING {
        closed.note(DoorOutcome::Declined);
    }
    assert!(!closed.is_open());
    // (flags, route with the door open)
    let rows = [
        (&["--seq", ".name"][..], OwnedRoute::WhereAnswered),
        (&["--seq", "-c", "keys"], OwnedRoute::WhereAnswered),
        // A slurped stream is one array, read the way `--stream -s`'s is (#5764).
        (&["--seq", "-s", ".name"], OwnedRoute::Off),
        // Plain JSON and DSV rows have no door here.
        (&[".name"], OwnedRoute::Off),
        // A `--stream` event is read where it is, closed door or not.
        (&["--stream", ".[1]"], OwnedRoute::Always),
        (&["--seq", "--stream", ".[1]"], OwnedRoute::Always),
        // #7567: so is a `--stream-errors` event.
        (&["--stream-errors", ".[1]"], OwnedRoute::Always),
        (&["--seq", "--stream-errors", ".[1]"], OwnedRoute::Always),
    ];
    for (argv, want) in rows {
        assert!(route(argv, &open) == want, "{argv:?}, door open");
        let closed_want = if want == OwnedRoute::WhereAnswered {
            OwnedRoute::Off
        } else {
            want
        };
        assert!(route(argv, &closed) == closed_want, "{argv:?}, door closed");
    }
}

/// #6620: the main loop's own call counts what the door did with each record: a program no
/// door answers closes it after a run and asks again after the stretch, a program it answers
/// keeps it open, and a closed door reads each record through its own index (which prints what
/// the open one does).
#[test]
fn the_main_loop_closes_the_door_on_a_program_it_declines_6620() {
    use clap::Parser;
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: true,
        convention: JsonConvention::JqCompat,
    };
    let record = OwnedValue::object_from([
        ("id".to_string(), OwnedValue::Int(7)),
        ("name".to_string(), OwnedValue::String("n".into())),
    ]);
    let args = JqCommand::try_parse_from(["jq", "--seq", "-c", "."]).unwrap();
    // Whether the door is open before each of `records` records of `filter`, and what each printed.
    let run = |filter: &str, records: usize| -> (Vec<bool>, Vec<Vec<String>>) {
        let expr = jq::parse(filter).expect("parses");
        let mut door = DoorMemory::default();
        let (mut open, mut printed) = (Vec::new(), Vec::new());
        for _ in 0..records {
            open.push(door.is_open());
            let mut outputs = Vec::new();
            evaluate_queue_record(
                &args,
                &mut door,
                &record,
                &expr,
                &EvalContext::default(),
                &ErrorAt::Fixed(InputLocation::unknown()),
                &mut ErrorSink::default(),
                &config,
                &mut |_, value| {
                    outputs.push(value.to_json());
                    Ok(true)
                },
            )
            .expect("evaluates");
            printed.push(outputs);
        }
        (open, printed)
    };
    let n = usize::from(DOOR_DECLINES_BEFORE_CLOSING);
    let stretch = DOOR_FIRST_CLOSE as usize;
    for filter in ["[.id + 1]", "del(.name)"] {
        let (open, printed) = run(filter, n + stretch + 3);
        let mut want = vec![true; n]; // the run of declines
        want.extend(vec![false; stretch]); // the stretch
        want.extend([true, false, false]); // the probe, declined, closes it again
        assert_eq!(open, want, "{filter}: when the door is asked");
        assert!(
            printed.windows(2).all(|pair| pair[0] == pair[1]),
            "{filter}: every route prints the same"
        );
    }
    for filter in [".name", "{id,name}", "[.id,.name]", "keys"] {
        let (open, _) = run(filter, n + stretch + 3);
        assert!(
            open.iter().all(|asked| *asked),
            "{filter}: an answered program keeps the door open"
        );
    }
}

/// #6620: a run of declines closes the door for a stretch of records, a record the door answers
/// ends the run and the backoff, and the record after a stretch asks again: a decline of it
/// closes the door for twice as long, up to a ceiling, and an answer reopens it for good.
#[test]
fn a_run_of_declines_closes_the_owned_door_for_a_stretch_6620() {
    use DoorOutcome::{Answered, Declined, NotAsked};
    let n = DOOR_DECLINES_BEFORE_CLOSING;
    let mut door = DoorMemory::default();
    assert!(door.is_open());
    for _ in 0..n - 1 {
        door.note(Declined);
    }
    assert!(door.is_open(), "one short of the run");
    door.note(Answered);
    for _ in 0..n - 1 {
        door.note(Declined);
    }
    assert!(door.is_open(), "an answer ended the run");
    // A record the door was not asked about (`.`, `--preserve-input`) neither counts nor ends it.
    door.note(NotAsked);
    door.note(Declined);
    assert!(!door.is_open(), "a full run closes it");
    // The records of the stretch are read without asking; the one after it asks again.
    for left in (1..=DOOR_FIRST_CLOSE).rev() {
        assert!(!door.is_open(), "{left} records left of the first stretch");
        door.note(NotAsked);
    }
    assert!(door.is_open(), "the stretch is over");
    door.note(Declined);
    assert!(!door.is_open(), "one decline of the probe closes it again");
    for _ in 0..2 * DOOR_FIRST_CLOSE - 1 {
        door.note(NotAsked);
        assert!(!door.is_open(), "the second stretch is twice as long");
    }
    door.note(NotAsked);
    assert!(door.is_open());
    door.note(Answered);
    door.note(Declined);
    assert!(door.is_open(), "an answered probe starts the count again");
    // The stretch stops doubling at the ceiling.
    let mut door = DoorMemory::default();
    let mut longest = 0;
    for _ in 0..40 {
        for _ in 0..n {
            door.note(Declined);
            if !door.is_open() {
                break;
            }
        }
        longest = longest.max(door.closed_for);
        while !door.is_open() {
            door.note(NotAsked);
        }
    }
    assert_eq!(longest, DOOR_LONGEST_CLOSE);
}

/// #6620: `evaluate_input_streaming_via` says what `WhereAnswered` did, which is what the main
/// loop's [`DoorMemory`] counts, and no other route ever asks. The programs are the ones #6620
/// measured: `.name`, `[.id,.name]` and `keys` are answered, `[.id + 1]` and `del(.name)` are declined;
/// `.` is answered before any route.
#[test]
fn the_door_reports_what_it_did_6620() {
    use DoorOutcome::{Answered, Declined, NotAsked};
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: true,
        convention: JsonConvention::JqCompat,
    };
    let record = OwnedValue::object_from([
        ("id".to_string(), OwnedValue::Int(7)),
        ("name".to_string(), OwnedValue::String("n".into())),
    ]);
    let run = |filter: &str, route: OwnedRoute| -> (Vec<String>, DoorOutcome) {
        let expr = jq::parse(filter).expect("parses");
        let mut outputs = Vec::new();
        let mut sink = ErrorSink::default();
        let outcome = evaluate_input_streaming_via(
            &record,
            &expr,
            &EvalContext::default(),
            &ErrorAt::Fixed(InputLocation::unknown()),
            &mut sink,
            &config,
            route,
            &mut |_, value| {
                outputs.push(value.to_json());
                Ok(true)
            },
        )
        .expect("evaluates");
        (outputs, outcome)
    };
    for (filter, want) in [
        (".name", Answered),
        ("{id,name}", Answered),
        (".", NotAsked),
        // #6620: a comma of reads and `keys` are doors now.
        ("[.id,.name]", Answered),
        ("keys", Answered),
        ("[.id + 1]", Declined),
        ("del(.name)", Declined),
    ] {
        let (expected, off) = run(filter, OwnedRoute::Off);
        assert_eq!(off, NotAsked, "{filter}: the old route asks nothing");
        let (got, said) = run(filter, OwnedRoute::WhereAnswered);
        assert_eq!(got, expected, "{filter}: outputs");
        assert_eq!(said, want, "{filter}: what the door did");
        let (got, always) = run(filter, OwnedRoute::Always);
        assert_eq!(got, expected, "{filter}: outputs, always");
        assert_eq!(always, NotAsked, "{filter}: `Always` never declines");
    }
}

/// #6620: a `--seq` stream with a diagnostic is walked once, not by the clean check and again by
/// the route that reads it. A file is read once too. A slurp keeps both walks (it is a different
/// walk), and a stream with an empty record in its last buffer, which jq 1.7.1 ended at (#2998)
/// and jq 1.8.2 reads past (#7718), is walked once like any other.
#[test]
fn a_seq_stream_with_a_diagnostic_is_walked_once_6620() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let walks_made = |text: &[u8], flags: &[&str]| -> usize {
        let path = dir.path().join("s.seq");
        std::fs::write(&path, text).unwrap();
        let mut argv = vec!["jq", "--seq"];
        argv.extend_from_slice(flags);
        argv.push(".name");
        argv.push(path.to_str().unwrap());
        let cmd = JqCommand::try_parse_from(argv).unwrap();
        let before = model_seq::whole_walks_made();
        let (mut open_failed, mut opened) = (false, Vec::new());
        assert!(
            seq_plain_json_inputs(&cmd).expect("reads").is_none(),
            "a stream with a diagnostic is not clean"
        );
        get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
            .expect("no exit code")
            .expect("reads");
        // What the run holds for the program's reads is not left for the next run on this thread.
        LAZY_SEQ_INPUTS.with(|slot| slot.borrow_mut().take());
        SEQ_PREREAD.with(|slot| slot.borrow_mut().take());
        model_seq::whole_walks_made() - before
    };
    let faulty: &[u8] = b"\x1e{\"name\":1}\n\x1e{\"name\":\n\x1e{\"name\":3}\n";
    assert_eq!(walks_made(faulty, &[]), 1, "the walk is handed on");
    assert_eq!(walks_made(faulty, &["-c"]), 1);
    // Stdin's bytes come back through the pushback, and the walk goes with them.
    let cmd = JqCommand::try_parse_from(["jq", "--seq", ".name"]).unwrap();
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(faulty.to_vec()));
    let before = model_seq::whole_walks_made();
    let (mut open_failed, mut opened) = (false, Vec::new());
    assert!(seq_plain_json_inputs(&cmd).expect("reads").is_none());
    get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
        .expect("no exit code")
        .expect("reads");
    LAZY_SEQ_INPUTS.with(|slot| slot.borrow_mut().take());
    assert_eq!(model_seq::whole_walks_made() - before, 1, "stdin");
    // The streams the handoff declines keep the walk each route makes.
    assert_eq!(walks_made(faulty, &["-s"]), 2, "a slurp walks for itself");
    assert_eq!(
        walks_made(b"\x1e{\"name\":1}\n\x1e\x1e{\"name\":", &[]),
        1,
        "an empty record in the last buffer, before a record cut short"
    );
}

/// Streams of RS bytes, newlines and the characters JSON is made of, from a fixed seed: most are
/// malformed, and some hold an empty record in the last buffer (#2998, #7718).
fn random_seq_streams(count: usize) -> Vec<Vec<u8>> {
    let alphabet: &[u8] = b"\x1e\x1e\x1e\n\n {}[]\":,1a0.tnul-";
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    (0..count)
        .map(|_| {
            let len = 1 + (next() % 40) as usize;
            (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect()
        })
        .collect()
}

/// #6620: the walk the check keeps (one that records faults) gives the verdict the walk that
/// records none gives, and is the walk the reading route would have made. The streams reach
/// empty records in the last buffer (where jq 1.7.1 ended the stream, #2998, and 1.8.2 reads
/// on, #7718), warnings, faults and clean shapes.
#[test]
fn the_kept_walk_decides_as_the_stopping_walk_did_6620() {
    let mut streams = random_seq_streams(20_000);
    // Streams only the walk finds clean (the record check wants an LF after each record).
    streams.extend([
        b"\x1e\"a\"\x1e\"b\"".to_vec(),
        b"\x1e[1] \x1e{}".to_vec(),
        b"\x1e{\"a\":1}\x1e{\"a\":2}".to_vec(),
        // An empty record in the last buffer (#2998, #7718): read past, and the stream is clean
        // when the records around it are.
        b"\x1e1\n\x1e\x1e2\n".to_vec(),
        b"\x1e1\n\x1e\x1e".to_vec(),
        b"\x1e{\"a\":1}\n\x1e\x1e{\"a\":2}".to_vec(),
        b"\x1e{\"a\":1}\n\x1e\x1e{\"a\":2}\n".to_vec(),
        b"\x1e1\n\x1e\x1e2 ".to_vec(),
        b"\x1e\x1e1\n".to_vec(),
        b"\x1e1\n\x1e\x1e\n".to_vec(),
        // A warning before it makes the stream not clean whatever follows.
        b"\x1e1\n\x1e2}\n\x1e\x1e3".to_vec(),
        b"\x1e1\n\x1e}\n\x1e\x1e".to_vec(),
        b"\x1e{\"a\":1}\n\x1etru\n\x1e\x1e".to_vec(),
    ]);
    // The final-buffer boundaries of jq's `fgets` (4095-byte chunks): records padded to sizes on
    // both sides of 4094, 4095, 4096 and 8190 bytes, ending in a drop, a warning or neither.
    for target in [4093, 4094, 4095, 4096, 4097, 8189, 8190, 8191, 8192] {
        for tail in [&b"\x1e\x1e2"[..], b"\x1e\x1e", b"\x1e}", b"\x1e[1]\n"] {
            let mut raw = b"\x1e1\n".to_vec();
            while raw.len() + tail.len() < target {
                raw.push(b' ');
            }
            raw.extend_from_slice(tail);
            streams.push(raw.clone());
            // The same stream with a newline-free padding before the tail, and one with a line
            // break every 100 bytes, so the final buffer starts in different places.
            let mut broken = b"\x1e1\n".to_vec();
            while broken.len() + tail.len() < target {
                broken.push(if broken.len().is_multiple_of(100) {
                    b'\n'
                } else {
                    b' '
                });
            }
            broken.extend_from_slice(tail);
            streams.push(broken);
        }
    }
    let (mut clean, mut kept) = (0, 0);
    for raw in streams {
        let stopping = seq_stream_as_plain_json_with(raw.clone(), false, None);
        let keeping = seq_stream_as_plain_json_with(raw.clone(), false, Some(true));
        match (stopping, keeping) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a, b, "{raw:?}");
                assert!(!b.contains(&ASCII_RS), "{raw:?}: every RS is blanked");
                clean += 1;
            }
            (Err((a, _)), Err((b, walk))) => {
                assert_eq!(a, b, "{raw:?}");
                let walk = walk.expect("every walked stream hands its walk on");
                kept += 1;
                // The walk the reading route makes over the same bytes.
                let sources = [(None, raw.clone())];
                // #7987 step 10a: the reader model's.
                let mut fresh = model_seq::walk_whole(&sources, false, true, false, &mut |_, _| {});
                assert_eq!(walk.values, fresh.values, "{raw:?}");
                assert_eq!(walk.locations, fresh.locations, "{raw:?}");
                assert_eq!(walk.faults, fresh.faults, "{raw:?}");
                assert_eq!(
                    walk.slurp_position_lost, fresh.slurp_position_lost,
                    "{raw:?}"
                );
                fresh.values.clear();
            }
            (stopping, keeping) => panic!(
                "{raw:?}: the stopping walk says {}, the kept one {}",
                stopping.is_ok(),
                keeping.is_ok()
            ),
        }
    }
    // The test must reach each shape, or it proves nothing.
    assert!(clean >= 3, "{clean} clean streams");
    assert!(kept > 1_000, "{kept} streams handed on");
}

/// #6620: reading a `--seq` file the check found not clean from the check's own bytes and walk
/// gives what reading and walking it again does, and does not read it again: the file is
/// replaced between the two, and the read still holds the stream the walk saw.
#[test]
fn a_handed_walk_reads_what_a_second_walk_would_6620() {
    use clap::Parser;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.seq");
    let argv = ["jq", "--seq", ".name", path.to_str().unwrap()];
    let cmd = JqCommand::try_parse_from(argv).unwrap();
    // What the lazy producer holds after `get_inputs`: records, places, and faults.
    type Held = (
        Vec<u8>,
        Vec<(usize, usize)>,
        jq::LineTable,
        Vec<(usize, String)>,
    );
    // Held after `get_inputs`, and whether the check kept its walk and the file's bytes.
    let read = |text: &[u8], handoff: bool, replace_with: Option<&[u8]>| -> Option<(Held, bool)> {
        std::fs::write(&path, text).unwrap();
        if seq_plain_json_inputs(&cmd).expect("reads").is_some() {
            return None;
        }
        let kept = SEQ_PREREAD.with(|slot| slot.borrow().is_some());
        if !handoff {
            SEQ_PREREAD.with(|slot| slot.borrow_mut().take());
        }
        if let Some(other) = replace_with {
            std::fs::write(&path, other).unwrap();
        }
        let (mut open_failed, mut opened) = (false, Vec::new());
        get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
            .expect("no exit code")
            .expect("reads");
        SEQ_PREREAD.with(|slot| slot.borrow_mut().take());
        let lazy = LAZY_SEQ_INPUTS.with(|slot| slot.borrow_mut().take())?;
        let errors = lazy
            .errors
            .map(|(before, t)| (before, t.error.message))
            .collect();
        Some(((lazy.combined, lazy.ranges, lazy.places, errors), kept))
    };
    let (mut compared, mut read_once) = (0, 0);
    for raw in random_seq_streams(600) {
        let Some((rewalked, _)) = read(&raw, false, None) else {
            continue;
        };
        let (handed, kept) = read(&raw, true, None).expect("the same stream takes the same route");
        assert_eq!(handed, rewalked, "{raw:?}");
        compared += 1;
        if kept {
            // Replaced after the check: the handed-on bytes are the ones that were walked.
            let (replaced, _) = read(&raw, true, Some(b"\x1e{\"name\":0}\n")).expect("handed");
            assert_eq!(replaced, rewalked, "{raw:?}, file replaced after the check");
            read_once += 1;
        }
    }
    assert!(
        compared > 50,
        "{compared} streams reached the lazy producer"
    );
    assert!(read_once > 50, "{read_once} files read once");
}

/// #5624: the filter `.` over an owned input -- a `--stream` event, a `--seq` record, a DSV
/// row -- hands the input on without writing it out and indexing the text for a cursor, and
/// the shapes that read the input still build that document. The pin must be able to fail: it
/// does, with the shortcut removed from `evaluate_input_streaming`.
#[test]
fn identity_over_an_owned_input_builds_no_bridge_document_5624() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    let input = OwnedValue::array_from(vec![
        OwnedValue::from_number_bytes::<jq::JqSemantics>(b"1.50"),
        OwnedValue::String("a".into()),
        OwnedValue::object_from([(
            "b".to_string(),
            OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN), OwnedValue::Null]),
        )]),
    ]);
    let run = |filter: &str| -> (Vec<String>, usize) {
        let expr = jq::parse(filter).expect("parses");
        let before = bridge_docs::built();
        let mut outputs = Vec::new();
        let mut sink = ErrorSink::default();
        evaluate_input_streaming(
            &input,
            &expr,
            &EvalContext::default(),
            &ErrorAt::Fixed(InputLocation::unknown()),
            &mut sink,
            &config,
            &mut |_, value| {
                outputs.push(value.to_json());
                Ok(true)
            },
        )
        .expect("evaluates");
        (outputs, bridge_docs::built() - before)
    };
    let expected = vec![input.to_json()];
    for filter in [".", "(.)", ". | .", "((.))", "(. | .) | ."] {
        assert_eq!(run(filter), (expected.clone(), 0), "{filter}");
    }
    // Whatever reads the input, or is not just `.`, still needs the document.
    for filter in [
        ".[0]",
        ". , .",
        ".[1] | .",
        "def f: .; f",
        "length",
        ". as $x | $x",
    ] {
        let (outputs, built) = run(filter);
        assert_eq!(built, 1, "{filter}");
        assert!(!outputs.is_empty(), "{filter}");
    }
    // The nesting ceiling of a converted output (256 containers) holds for the shortcut too: 256
    // containers around a scalar print (#6631: the scalar is no level), 257 do not.
    for (depth, prints) in [(255usize, 1usize), (256, 1), (257, 0), (300, 0)] {
        let mut nest = OwnedValue::Int(1);
        for _ in 0..depth {
            nest = OwnedValue::array_from(vec![nest]);
        }
        let mut sink = ErrorSink::default();
        let mut outputs = 0;
        evaluate_input_streaming(
            &nest,
            &jq::parse(".").expect("parses"),
            &EvalContext::default(),
            &ErrorAt::Fixed(InputLocation::unknown()),
            &mut sink,
            &config,
            &mut |_, _| {
                outputs += 1;
                Ok(true)
            },
        )
        .expect("evaluates");
        assert_eq!(outputs, prints, "{depth} levels");
    }
    // A value past the print depth is refused with no output, as the route does for any output.
    let mut deep = OwnedValue::Int(1);
    for _ in 0..succinctly::jq::MAX_VALUE_TREE_DEPTH {
        deep = OwnedValue::array_from(vec![deep]);
    }
    let mut sink = ErrorSink::default();
    let mut outputs = 0;
    evaluate_input_streaming(
        &deep,
        &jq::parse(".").expect("parses"),
        &EvalContext::default(),
        &ErrorAt::Fixed(InputLocation::unknown()),
        &mut sink,
        &config,
        &mut |_, _| {
            outputs += 1;
            Ok(true)
        },
    )
    .expect("evaluates");
    assert_eq!(outputs, 0, "an over-deep value prints nothing");
}

#[test]
fn print_owned_json_stops_at_print_depth_3009() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    let print = |level| {
        let mut out = Vec::new();
        print_owned_json(
            &mut out,
            &OwnedValue::Int(1),
            &JqCompatFormatter,
            &config,
            level,
        )
        .unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(print(succinctly::jq::JQ_MAX_PRINT_DEPTH), "1");
    assert_eq!(
        print(succinctly::jq::JQ_MAX_PRINT_DEPTH + 1),
        succinctly::jq::SKIPPED_TOO_DEEP
    );
    assert_eq!(
        print(MAX_VALUE_TREE_DEPTH),
        succinctly::jq::SKIPPED_TOO_DEEP
    );
}

/// #3034: `print_json`'s `JqValue::Cursor` arm decodes a reindex bridge
/// token to the float it stands for, rather than printing the token's
/// raw span through `format_raw_number` -- the streaming-writer
/// counterpart of `test_standard_json_to_jq_value_decodes_bridge_token_
/// 3034` above.
///
/// Like that test, direct construction rather than a CLI-level
/// regression test: `evaluate_bytes_streaming`'s `index` is always built
/// with the plain `JsonIndex::build` over a real user document, never
/// `build_reindex` (its own doc comment), so this arm has no reachable
/// caller in the shipped binary today -- pinned here so it doesn't
/// silently bit-rot if a future one routes bridge text through it.
#[test]
fn test_write_output_jq_value_decodes_bridge_token_cursor_3034() {
    let token = OwnedValue::Float(f64::INFINITY).to_json_input_bridge();
    let json = format!("[{token}]");
    let bytes = json.as_bytes();
    let index = JsonIndex::build_reindex(bytes);
    let cursor = index.root(bytes).first_child().expect("one element");
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    let mut out = Vec::new();
    write_output_jq_value(&mut out, &JqValue::Cursor(cursor), &config, &mut Vec::new())
        .expect("a bridge-text cursor prints cleanly");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("{}\n", OwnedValue::Float(f64::INFINITY).to_json()),
        "{token}"
    );
}

/// #3265: a record whose value fails to decode partway through writes
/// nothing, not even the `--seq` RS that would otherwise lead it (the
/// #1830 rule). The CLI can't reach this under `--seq`, whose own input
/// handling drops a malformed document first, so it is pinned here.
/// A good record through the same scratch buffer afterwards is written
/// whole, so the failed render leaves nothing behind in the buffer.
#[test]
fn write_output_jq_value_writes_nothing_for_a_failed_record_3265() {
    for seq in [false, true] {
        for compact in [true, false] {
            let config = OutputConfig {
                compact,
                raw_output: true,
                join_output: false,
                raw_output0: false,
                ascii_output: false,
                color_output: false,
                color_scheme: ColorScheme::default(),
                sort_keys: false,
                indent_string: if compact { String::new() } else { "  ".into() },
                unbuffered: false,
                seq,
                convention: JsonConvention::JqCompat,
            };
            let mut scratch = Vec::new();
            let bad: &[u8] = br#"{"a":[1,{"b":tru}]}"#;
            let bad_index = JsonIndex::build(bad);
            let mut out = Vec::new();
            let err = write_output_jq_value(
                &mut out,
                &JqValue::Cursor(bad_index.root(bad)),
                &config,
                &mut scratch,
            );
            assert!(err.is_err(), "seq={seq} compact={compact}");
            assert_eq!(out, b"", "seq={seq} compact={compact}");

            let good: &[u8] = b"[1]";
            let good_index = JsonIndex::build(good);
            write_output_jq_value(
                &mut out,
                &JqValue::Cursor(good_index.root(good)),
                &config,
                &mut scratch,
            )
            .expect("a well-formed record prints");
            let body = if compact { "[1]" } else { "[\n  1\n]" };
            let rs = if seq { "\u{1e}" } else { "" };
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!("{rs}{body}\n"),
                "seq={seq} compact={compact}"
            );
        }
    }
}

/// #3265: a record bigger than `MAX_RETAINED_RECORD_SCRATCH` is written
/// whole, and its buffer is released afterwards rather than kept for the
/// rest of the stream. A small record keeps the buffer for reuse.
///
/// The records carry a `1e2`, which jq respells `1E+2`: a canonical record
/// is echoed from the document without touching the buffer (#3909), and
/// this test is about the records that are rendered into it.
#[test]
fn write_output_jq_value_releases_an_oversized_scratch_3265() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    let filler = "x".repeat(MAX_RETAINED_RECORD_SCRATCH);
    let big = format!("[\"{filler}\",1e2]");
    let want_big = format!("[\"{filler}\",1E+2]\n");
    let mut scratch = Vec::new();
    let mut out = Vec::new();
    let index = JsonIndex::build(big.as_bytes());
    write_output_jq_value(
        &mut out,
        &JqValue::Cursor(index.root(big.as_bytes())),
        &config,
        &mut scratch,
    )
    .expect("a large record prints");
    assert_eq!(out, want_big.as_bytes());
    assert_eq!(scratch.capacity(), 0, "the oversized buffer is dropped");

    let small: &[u8] = b"[1e2]";
    let index = JsonIndex::build(small);
    write_output_jq_value(
        &mut out,
        &JqValue::Cursor(index.root(small)),
        &config,
        &mut scratch,
    )
    .expect("a small record prints");
    assert!(scratch.capacity() > 0, "a small buffer is kept for reuse");
}

/// #3909: a cursor whose text is already the compact record is written
/// from the document, so no record is rendered and the buffer is never
/// grown -- at any size, which is what keeps a large echoed record from
/// costing a second copy of itself in memory.
#[test]
fn write_output_jq_value_echoes_a_canonical_cursor_without_the_buffer_3909() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: true,
        convention: JsonConvention::JqCompat,
    };
    let big = format!(
        "[\"{}\",{{\"a\":[1,2]}}]",
        "x".repeat(MAX_RETAINED_RECORD_SCRATCH)
    );
    let mut scratch = Vec::new();
    let mut out = Vec::new();
    let index = JsonIndex::build(big.as_bytes());
    write_output_jq_value(
        &mut out,
        &JqValue::Cursor(index.root(big.as_bytes())),
        &config,
        &mut scratch,
    )
    .expect("a canonical record prints");
    assert_eq!(out, format!("\u{1e}{big}\n").as_bytes());
    assert_eq!(scratch.capacity(), 0, "an echoed record is never buffered");

    // The same text with one respelled number is rendered, so the buffer
    // is what proves the test above could have failed.
    let respelled = big.replace("[1,2]", "[1e2,2]");
    let mut out = Vec::new();
    let index = JsonIndex::build(respelled.as_bytes());
    write_output_jq_value(
        &mut out,
        &JqValue::Cursor(index.root(respelled.as_bytes())),
        &config,
        &mut scratch,
    )
    .expect("a respelled record prints");
    assert_eq!(
        out,
        format!("\u{1e}{}\n", big.replace("[1,2]", "[1E+2,2]")).as_bytes()
    );
}

/// #3909: the object arm of `print_json` echoes a cursor-valued field from
/// the document the way the array arm echoes an element, and re-renders a
/// field whose text is not the compact record. No CLI route puts an object
/// of cursors in front of the printer (`standard_json_to_jq_value` builds
/// one for a cursor's own object), so the arm is driven directly.
#[test]
fn print_json_object_echoes_canonical_cursor_fields_3909() {
    let config = OutputConfig {
        compact: true,
        raw_output: false,
        join_output: false,
        raw_output0: false,
        ascii_output: false,
        color_output: false,
        color_scheme: ColorScheme::default(),
        sort_keys: false,
        indent_string: String::new(),
        unbuffered: false,
        seq: false,
        convention: JsonConvention::JqCompat,
    };
    // `a` is canonical and echoed; `b` holds `1e2`, which jq respells
    // `1E+2`, so its field is rendered rather than echoed.
    let json: &[u8] = br#"{"a":{"x":[1,2]},"b":{"n":1e2}}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = standard_json_to_jq_value(cursor.value(), &cursor).unwrap();
    assert!(matches!(value, JqValue::Object(_)));
    let mut out = Vec::new();
    let mut scratch = Vec::new();
    write_output_jq_value(&mut out, &value, &config, &mut scratch).unwrap();
    assert_eq!(out, b"{\"a\":{\"x\":[1,2]},\"b\":{\"n\":1E+2}}\n");
}

/// #1192: `generic_result_to_jq_values`'s own `One`/`Many` arms --
/// direct construction, since no ordinary top-level jq/yq expression
/// found during this fix's development routes a *document-sourced*
/// decode failure through this wrapper (see the sibling note on
/// `standard_json_to_jq_value`'s doc comment).
/// A locator whose every value is at `<stdin>:1`, for the glue's unit tests.
fn known_location_4178() -> ValueLocator<'static> {
    ValueLocator::new(b"", None, Some(1), Seam::NONE)
}

#[test]
fn test_generic_result_to_jq_values_one_ok_and_err_1192() {
    let json: &[u8] = b"\"hello\"";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::One(value),
        cursor,
        &LazyLocation::new(&known_location_4178(), 0),
        &mut sink,
    );
    assert_eq!(out.len(), 1);
    assert!(!sink.hit());

    let json: &[u8] = b"\"\xff\xfe\"";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let value = cursor.value();
    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::One(value),
        cursor,
        &LazyLocation::new(&known_location_4178(), 0),
        &mut sink,
    );
    assert!(out.is_empty());
    assert!(sink.hit());
}

/// #1192: `generic_result_to_jq_values`'s `Many` arm stops at the first
/// decode failure, keeping the already-converted prefix and reporting
/// exactly once -- matching how an ordinary `error`/`break` mid-
/// generator stops the rest of a stream elsewhere in this evaluator
/// (#1164), not a "skip the bad one and keep going" semantic.
#[test]
fn test_generic_result_to_jq_values_many_stops_at_first_failure_1192() {
    let json: &[u8] = b"[1, \"\xff\xfe\", 3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let StandardJson::Array(elements) = cursor.value() else {
        panic!("expected an array");
    };
    let vs: Vec<StandardJson<_>> = elements.collect();
    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::Many(vs),
        cursor,
        &LazyLocation::new(&known_location_4178(), 0),
        &mut sink,
    );
    assert!(matches!(
        out.as_slice(),
        [OutputItem::Lazy(JqValue::RawNumber(_))]
    ));
    assert!(sink.hit());
}

/// #2103 review: `generic_result_to_jq_values`'s `None`/`Error`/
/// `ManyOwned`/`Break`/`Halt`/`Partial` arms all lost their only route
/// once the eager M2 evaluator was deleted (#2103) -- its sole remaining
/// caller, `evaluate_bytes_streaming`, feeds it exclusively through
/// `generic_item_to_result`, which only ever produces `One`/`OneCursor`/
/// `Owned`/`LazyKeys`/`LazyIndexRange`/`LazySeq` per item, plus a bare
/// `Owned` from the input-queue-bridge branch; the top-level `Control`
/// a filter escapes with is reported by that caller directly (its own
/// `match control` a few lines up), never funneled back through this
/// function. Direct construction, same as the `One`/`Many` precedent
/// above (#1192) -- these variants are exhaustiveness/symmetry with
/// `GenericResult`'s other producers (`eval.rs`'s owned path), not code
/// this binary's own CLI surface can reach today.
#[test]
fn test_generic_result_to_jq_values_terminal_arms_2103() {
    let json: &[u8] = b"null";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let locator = known_location_4178();
    let at = LazyLocation::new(&locator, 0);

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(GenericResult::None, cursor, &at, &mut sink);
    assert!(out.is_empty());
    assert!(!sink.hit());

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::Error(EvalError::new("boom")),
        cursor,
        &at,
        &mut sink,
    );
    assert!(out.is_empty());
    assert!(sink.hit());

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::ManyOwned(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
        cursor,
        &at,
        &mut sink,
    );
    // #3009: `ManyOwned` now reaches the writer as owned values rather
    // than as rebuilt `JqValue`s -- this assertion is where that routing
    // is visible.
    assert!(matches!(
        out.as_slice(),
        [
            OutputItem::Owned(OwnedValue::Int(1)),
            OutputItem::Owned(OwnedValue::Int(2))
        ]
    ));
    assert!(!sink.hit());

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::Break("out".to_string()),
        cursor,
        &at,
        &mut sink,
    );
    assert!(out.is_empty());
    assert!(sink.hit());

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(GenericResult::Halt(3), cursor, &at, &mut sink);
    assert!(out.is_empty());
    assert_eq!(sink.halted(), Some(3));

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::Partial(
            vec![OwnedValue::Int(1)],
            jq::Control::Error(EvalError::new("boom")),
        ),
        cursor,
        &at,
        &mut sink,
    );
    assert!(matches!(
        out.as_slice(),
        [OutputItem::Owned(OwnedValue::Int(1))]
    ));
    assert!(sink.hit());

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::Partial(vec![OwnedValue::Int(1)], jq::Control::Break("out".into())),
        cursor,
        &at,
        &mut sink,
    );
    assert!(matches!(
        out.as_slice(),
        [OutputItem::Owned(OwnedValue::Int(1))]
    ));
    assert!(sink.hit());

    let mut sink = ErrorSink::default();
    let out = generic_result_to_jq_values(
        GenericResult::Partial(vec![OwnedValue::Int(1)], jq::Control::Halt(7)),
        cursor,
        &at,
        &mut sink,
    );
    assert!(matches!(
        out.as_slice(),
        [OutputItem::Owned(OwnedValue::Int(1))]
    ));
    assert_eq!(sink.halted(), Some(7));
}

/// #2103 review (coverage-diff bot, PR #2652): `generic_result_to_jq_values`'s
/// `ManyCursor` arm has the identical unreachable-via-CLI story as the
/// batch `test_generic_result_to_jq_values_terminal_arms_2103` above
/// already covers -- `evaluate_bytes_streaming`'s sole conversion route,
/// `generic_item_to_result`, never produces a `Many`/`ManyCursor`/
/// `ManyOwned` `GenericResult` from a single `GenericItem` (there is no
/// `GenericItem` counterpart for any of the three). That batch's own
/// commit only pinned the six arms the earlier "eager M2 route deleted"
/// coverage-diff round flagged; `ManyCursor` surfaced as its own,
/// separate finding once the `keys_unsorted[]` cursor-preservation fix
/// (#2103's own change) shifted which other, unrelated arms the test
/// suite's existing `keys_unsorted`/`limit` shapes happened to reach.
/// Direct construction, same precedent as `Many`'s own #1192 test.
#[test]
fn test_generic_result_to_jq_values_many_cursor_2103() {
    let json: &[u8] = b"[1, 2, 3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let StandardJson::Array(elements) = cursor.value() else {
        panic!("expected an array"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the fixed b\"[1, 2, 3]\" literal above always decodes to StandardJson::Array (#2103)"
    };
    let cursors: Vec<_> = elements.cursor_iter().collect();
    let locator = known_location_4178();
    let at = LazyLocation::new(&locator, 0);

    let mut sink = ErrorSink::default();
    let out =
        generic_result_to_jq_values(GenericResult::ManyCursor(cursors), cursor, &at, &mut sink);
    assert_eq!(out.len(), 3);
    assert!(
        out.iter()
            .all(|v| matches!(v, OutputItem::Lazy(JqValue::Cursor(_)))),
        "{out:?}"
    );
    assert!(!sink.hit());
}

/// #8399: a lossy text (such as many parse faults ending in a cut UTF-8 sequence) still cuts
/// each resumed segment at the next fault in [`read_json_tail`], so total bytes scanned across
/// all segments stay linear in the text length rather than quadratic in the number of faults.
#[test]
fn read_json_tail_cuts_lossy_segments_past_a_fault_8399() {
    let faults_count = 4_000;
    let mut original = Vec::with_capacity(faults_count * 3 + 2);
    for _ in 0..faults_count {
        original.extend_from_slice(b"\x1e0\n");
    }
    original.extend_from_slice(b"\xe2\x82");

    let (raw, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&original);
    let lossy = LossySource::new(original, edits);
    let cx = TailContext {
        stream: false,
        file_start: (1, 0),
        src: 0,
        seam: &Seam::NONE,
        lossy: Some(&lossy),
        ends_stream: true,
        lines_before: 0,
        stop_at_fault: false,
    };
    let (mut values, mut ends, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    let mut first_fault = None;

    READ_JSON_TAIL_SEGMENT_BYTES.with(|n| n.set(0));
    read_json_tail(
        &raw,
        0,
        &cx,
        &mut values,
        &mut ends,
        &mut errors,
        &mut first_fault,
    )
    .expect("read_json_tail succeeds");
    let scanned = READ_JSON_TAIL_SEGMENT_BYTES.with(std::cell::Cell::get);

    assert_eq!(values.len(), 0);
    assert_eq!(errors.len(), faults_count + 1);
    assert_eq!(
        errors[0].1.error.message,
        "Invalid numeric literal at line 2, column 0"
    );
    assert_eq!(
        errors[1].1.error.message,
        "Invalid numeric literal at line 3, column 0"
    );
    // Iteration 0 sees the full text once; each subsequent iteration sees only its 3-byte fault
    // segment, so total segment bytes are ~2 * raw.len() (quadratic would be ~24 MB here).
    let len = raw.len();
    let bound = 3 * len;
    assert!(
        scanned <= bound,
        "expected <= {bound} segment bytes, got {scanned} for raw.len() = {len}"
    );
}
