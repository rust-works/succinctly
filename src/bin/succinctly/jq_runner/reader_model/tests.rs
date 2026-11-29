//! The reader model against jq 1.7.1, and `skip_plain` against `step`.

use super::*;
use crate::cli::jq_reader_profile::JQ_READER;
use succinctly::jq::jv_parse::{Event, Leaf, Step};

const NON_SEQ: ReadMode = ReadMode { seq: false };

/// A row's files: literal pieces, and runs of one byte.
#[derive(Clone, Copy)]
enum Piece {
    Lit(&'static [u8]),
    Run(u8, usize),
}
use Piece::{Lit, Run};

/// A row of the differential table: input files and what jq 1.7.1 prints for them
/// (`scripts/gen_reader_model_cases.py` says how each was captured).
struct Case {
    name: &'static str,
    /// The row was read under `--seq`.
    seq: bool,
    /// The row was read by jq's streaming parser (#7987, step 9).
    stream: Stream,
    files: &'static [&'static [Piece]],
    /// `/usr/bin/jq -nc '[limit(12; repeat(try [input, input_line_number, input_filename] catch
    /// [., input_line_number, input_filename]))]' f0 f1 ...`.
    jq171: &'static str,
    /// A recorded rule the model follows where jq 1.7.1 does not, and the answer under it, which
    /// is `succinctly jq`'s (the rule is implemented on every route).
    departs: Option<(&'static str, &'static str)>,
}

/// Which parser a row was read with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    /// The plain parser.
    Off,
    /// `--stream`: each fault is raised.
    Events,
    /// `--stream-errors`: each fault is the value `[message, path]`.
    Errors,
}

include!("jq171_cases.rs");

fn build(files: &[&[Piece]]) -> Vec<Vec<u8>> {
    files
        .iter()
        .map(|pieces| {
            let mut bytes = Vec::new();
            for piece in *pieces {
                match *piece {
                    Lit(text) => bytes.extend_from_slice(text),
                    Run(byte, count) => bytes.resize(bytes.len() + count, byte),
                }
            }
            bytes
        })
        .collect()
}

/// `text` as a JSON string, as jq's `-c` prints a message.
fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The first `calls` answers of `input` over `files`, as the model reads them.
fn model_reads(
    files: &[&[u8]],
    profile: &ReaderProfile,
    mode: ReadMode,
    calls: usize,
) -> Vec<Read> {
    let mut state = ReaderState::start(mode);
    let mut reads = Vec::new();
    while reads.len() < calls {
        state.step(files, profile, mode, &mut reads);
    }
    reads.truncate(calls);
    reads
}

/// The row's program over `files`, as the model reads them, printed as jq's `-c` prints it. A
/// value is its text in the inputs: every row's values are written as jq prints them.
fn render(files: &[&[u8]], mode: ReadMode) -> String {
    let stream: Vec<u8> = files.concat();
    let rendered: Vec<String> = model_reads(files, &JQ_READER, mode, 12)
        .iter()
        .map(|read| {
            let first = match read.item {
                Item::Value(span) => {
                    String::from_utf8_lossy(&stream[span.start..span.end]).into_owned()
                }
                Item::Fault(fault) => json_string(&fault.message()),
                Item::End => json_string("break"),
            };
            let name = read
                .at
                .file
                .map_or_else(|| String::from("null"), |file| format!("\"f{file}\""));
            format!("[{first},{},{name}]", read.at.line)
        })
        .collect();
    format!("[{}]", rendered.join(","))
}

/// The value jq's streaming parser builds for an event (`[path, leaf]` or `[path]`), or under
/// `--stream-errors` for a fault (`[message, path]`), from the parser that returned it: its leaf
/// and keys decoded by the crate's own value reader, as `jq_stream_errors` decodes them.
pub(super) fn event_value(
    stream: &[u8],
    item: Item<Event>,
    parser: &JvParser<'_, Events>,
) -> Option<succinctly::jq::OwnedValue> {
    use crate::cli::jq_stream_errors::materialize;
    use succinctly::jq::OwnedValue;
    let path: Vec<OwnedValue> = parser
        .event_path()
        .map(|step| match step {
            Step::Index(index) => materialize(index.to_string().as_bytes()),
            Step::Key(raw) => materialize(&[&b"\""[..], raw, b"\""].concat()),
            Step::Null => OwnedValue::Null,
        })
        .collect();
    let path = OwnedValue::Array(path.into_iter().collect());
    let mut parts = Vec::new();
    match item {
        Item::Value(event) => {
            parts.push(path);
            match event.leaf {
                Some(Leaf::Scalar(span)) => {
                    assert_eq!(parser.leaf_text(), &stream[span.start..span.end]);
                    parts.push(materialize(&stream[span.start..span.end]));
                }
                Some(Leaf::String(span)) => {
                    assert_eq!(parser.leaf_text(), &stream[span.start + 1..span.end - 1]);
                    parts.push(materialize(&stream[span.start..span.end]));
                }
                Some(Leaf::EmptyArray) => parts.push(materialize(b"[]")),
                Some(Leaf::EmptyObject) => parts.push(materialize(b"{}")),
                None => {}
            }
        }
        Item::Fault(fault) => {
            parts.push(OwnedValue::String(fault.message().into()));
            parts.push(path);
        }
        Item::End => return None,
    }
    Some(OwnedValue::Array(parts.into_iter().collect()))
}

/// The first `calls` answers of `input` over `files` as the streaming model reads them, rendered
/// as the row's program prints them: an event (and under `--stream-errors` a fault) is a value; a
/// fault under `--stream`, and `Malformed BOM` under both, is raised.
fn render_stream(files: &[&[u8]], mode: ReadMode, errors: bool, calls: usize) -> String {
    let stream: Vec<u8> = files.concat();
    let mut state = ReaderState::start(mode);
    let mut rendered = Vec::new();
    while rendered.len() < calls {
        state.step_events(files, &JQ_READER, mode, &mut |read, parser| {
            let first = match read.item {
                Item::Fault(fault) if !errors || fault.place == FaultPlace::Bom => {
                    json_string(&fault.message())
                }
                Item::End => json_string("break"),
                item => event_value(&stream, item, parser)
                    .expect("an event or a fault")
                    .to_json(),
            };
            let name = read
                .at
                .file
                .map_or_else(|| String::from("null"), |file| format!("\"f{file}\""));
            rendered.push(format!("[{first},{},{name}]", read.at.line));
        });
    }
    rendered.truncate(calls);
    format!("[{}]", rendered.join(","))
}

/// ADR-0033 step 3: the model, unused, answers every row of the differential table as jq 1.7.1
/// does, except where a recorded rule departs from it, where it answers by the rule. Step 9: so
/// does its streaming parser, on the rows read with `--stream` and `--stream-errors`.
#[test]
fn the_model_reads_every_row_as_jq_1_7_1_7987() {
    let mut failed = Vec::new();
    for case in CASES {
        let files = build(case.files);
        let files: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
        let mode = ReadMode { seq: case.seq };
        let got = match case.stream {
            Stream::Off => render(&files, mode),
            stream => render_stream(&files, mode, stream == Stream::Errors, 24),
        };
        let want = case.departs.map_or(case.jq171, |(_, expected)| expected);
        if got != want {
            failed.push(format!("{}:\n  model: {got}\n  want:  {want}", case.name));
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {} rows differ:\n{}",
        failed.len(),
        CASES.len(),
        failed.join("\n")
    );
}

/// The table covers what step 3 promises to prove (read boundaries, a fault on a long line, a
/// mark and a partial one, depth 256 and 257, a NUL outside and inside a string), and every row
/// that departs from jq 1.7.1 names a recorded rule and really departs.
#[test]
fn the_differential_table_covers_the_reader_edges_7987() {
    assert!(CASES.len() >= 90, "{} rows", CASES.len());
    assert!(
        CASES
            .iter()
            .filter(|case| case.stream != Stream::Off)
            .count()
            >= 30,
        "the streaming rows"
    );
    for needed in [
        "line_of_4095_then_newline",
        "token_cut_by_the_read",
        "fault_on_a_long_line_resumes_at_8190",
        "bom_whole",
        "bom_malformed_after_two",
        "bom_partial_one_at_end",
        "depth_256_objects",
        "depth_256_arrays_and_objects",
        "depth_257_arrays",
        "depth_257_objects",
        "nul_between_values",
        "nul_in_string",
        "stream_close_at_end_of_file",
        "stream_close_at_a_read_edge",
        "stream_deep_past_the_depth_limit",
        "stream_errors_paths",
        "seq_stream_truncated",
    ] {
        assert!(CASES.iter().any(|case| case.name == needed), "{needed}");
    }
    for case in CASES {
        if let Some((rule, expected)) = case.departs {
            assert!(
                rule.starts_with('#') || rule.starts_with("E2"),
                "{}",
                case.name
            );
            assert_ne!(expected, case.jq171, "{}", case.name);
        }
    }
}

/// Every reader fact is the profile's: the read length and the depth limit move the answer when
/// the profile moves them.
#[test]
fn the_model_reads_its_facts_from_the_profile_7987() {
    let short = ReaderProfile {
        read_len: 4,
        max_depth: 2,
        ..JQ_READER
    };
    let reads = |files: &[&[u8]], profile: &ReaderProfile, calls| -> Vec<String> {
        let stream = files.concat();
        model_reads(files, profile, NON_SEQ, calls)
            .iter()
            .map(|read| match read.item {
                Item::Value(span) => {
                    String::from_utf8_lossy(&stream[span.start..span.end]).into_owned()
                }
                Item::Fault(fault) => fault.message(),
                Item::End => String::from("break"),
            })
            .collect()
    };
    // `1 }` and the rest of its read: jq's whole line, or here four bytes, so `2` goes with it.
    let files: &[&[u8]] = &[b"1 }2 3 45\n"];
    assert_eq!(
        reads(files, &JQ_READER, 3),
        ["1", "Unmatched '}' at line 1, column 3", "break"]
    );
    assert_eq!(
        reads(files, &short, 4),
        ["1", "Unmatched '}' at line 1, column 3", "3", "45"]
    );
    let files: &[&[u8]] = &[b"[[]] [[[]]]\n"];
    assert_eq!(
        reads(files, &short, 2),
        [
            "[[]]",
            "Exceeds depth limit for parsing at line 1, column 8"
        ]
    );
    assert_eq!(reads(files, &JQ_READER, 2), ["[[]]", "[[[]]]"]);
}

/// A stuck `Malformed BOM` answers every call without reading, and `step` says so.
#[test]
fn a_malformed_mark_is_every_call_without_a_read_7987() {
    let files: &[&[u8]] = &[b"\xEF\xBB1\n", b"2\n"];
    let mut state = ReaderState::start(NON_SEQ);
    let mut reads = Vec::new();
    assert_eq!(
        state.step(files, &JQ_READER, NON_SEQ, &mut reads),
        Stop::Stuck
    );
    let stuck = state;
    for _ in 0..3 {
        assert_eq!(
            state.step(files, &JQ_READER, NON_SEQ, &mut reads),
            Stop::Stuck
        );
        assert_eq!(state, stuck);
    }
    assert_eq!(reads.len(), 4);
    for read in &reads {
        let Item::Fault(fault) = read.item else {
            panic!("{read:?}");
        };
        assert_eq!(fault.message(), "Malformed BOM");
        assert_eq!(
            read.at,
            Position {
                file: Some(0),
                line: 1
            }
        );
    }
    // A stuck state is no plain stretch.
    let run = PlainRun {
        file: 0,
        len: 2,
        newlines: 1,
        tail: 0,
        to_end: false,
        bom: false,
    };
    let stretch = PlainStretch {
        runs: &[run],
        files: 2,
        value_in_final_buffer: false,
    };
    assert_eq!(stuck.skip_plain(&stretch, &JQ_READER, NON_SEQ), None);
}

// ---------------------------------------------------------------------------------------------
// The `skip_plain == step` property.
// ---------------------------------------------------------------------------------------------

/// xorshift64, so a failing case can be rerun from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// A generated plain stream: its values, in order, as `(span, bare)` where `bare` is a number or
/// literal (completed by the byte after it), and the stream cut into files.
struct Generated {
    files: Vec<Vec<u8>>,
    values: Vec<(Span, bool)>,
}

/// White space whose lengths put newlines and values at and around the 4,095-byte read edges
/// (`read_len`), and short runs.
fn white_space(rng: &mut Rng, read_len: usize) -> Vec<u8> {
    let edge = [
        read_len - 2,
        read_len - 1,
        read_len,
        read_len + 1,
        2 * read_len - 1,
        2 * read_len,
        2 * read_len + 1,
    ];
    match rng.below(10) {
        0 => {
            // A long run of spaces, then maybe a newline right at its end.
            let mut run = vec![b' '; rng.pick(&edge).saturating_sub(rng.below(3)).max(1)];
            if rng.below(2) == 0 {
                run.push(b'\n');
            }
            run
        }
        1 => b"\n\n".to_vec(),
        2 => b"\r\n".to_vec(),
        3 => b"\t".to_vec(),
        4 | 5 => b"\n".to_vec(),
        _ => b" ".to_vec(),
    }
}

/// A plain stream: values separated by white space (none between two values a bracket or quote
/// already separates), maybe a whole mark at the front, maybe no white space at the end; cut into
/// one to five files at random bytes (inside tokens too), empty files among them.
fn generate(rng: &mut Rng, read_len: usize) -> Generated {
    const VALUES: &[(&[u8], bool)] = &[
        (b"1", true),
        (b"23", true),
        (b"-4.5e1", true),
        (b"true", true),
        (b"false", true),
        (b"null", true),
        (b"\"ab\"", false),
        (b"\"x\\\"y\"", false),
        (b"\"\"", false),
        (b"[1,2]", false),
        (b"[]", false),
        (b"{\"k\":[3,{}]}", false),
        (b"[\"a b\",\n4]", false),
    ];
    let mut stream = Vec::new();
    if rng.below(4) == 0 {
        stream.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    let bom = stream.len();
    if rng.below(3) == 0 {
        stream.extend(white_space(rng, read_len));
    }
    let mut values = Vec::new();
    let count = 1 + rng.below(12);
    let mut last_bare = false;
    for i in 0..count {
        let &(text, bare) = rng.pick(VALUES);
        if i > 0 && (bare && last_bare || rng.below(3) > 0) {
            stream.extend(white_space(rng, read_len));
        }
        let start = stream.len();
        stream.extend_from_slice(text);
        values.push((
            Span {
                start,
                end: stream.len(),
            },
            bare,
        ));
        last_bare = bare;
    }
    if rng.below(3) > 0 {
        stream.extend(white_space(rng, read_len));
    }
    // Cut points, never inside the mark (a mark cut across files is a trigger, not plain).
    let mut cuts: Vec<usize> = (0..rng.below(5))
        .map(|_| {
            if stream.len() > bom && rng.below(4) > 0 {
                bom + rng.below(stream.len() - bom + 1)
            } else if rng.below(2) == 0 {
                0
            } else {
                stream.len()
            }
        })
        .collect();
    cuts.sort_unstable();
    let mut files = Vec::new();
    let mut from = 0;
    for cut in cuts {
        files.push(stream[from..cut].to_vec());
        from = cut;
    }
    files.push(stream[from..].to_vec());
    Generated { files, values }
}

/// A plain `--seq` stream (#7987, step 8): records of RFC 7464's own framing, each an RS, white space
/// (newlines among it) around one value, and a newline, maybe a whole mark at the front; cut into one
/// to five files at random bytes (inside records and tokens too), empty files among them.
fn generate_seq(rng: &mut Rng, read_len: usize) -> Generated {
    const VALUES: &[(&[u8], bool)] = &[
        (b"1", true),
        (b"-4.5e1", true),
        (b"true", true),
        (b"null", true),
        (b"\"ab\"", false),
        (b"\"\"", false),
        (b"[1,2]", false),
        (b"{\"k\":[3,{}]}", false),
        (b"[\"a b\",\n4]", false),
    ];
    let mut stream = Vec::new();
    if rng.below(4) == 0 {
        stream.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    let mut values = Vec::new();
    for _ in 0..=rng.below(10) {
        stream.push(0x1e);
        if rng.below(3) == 0 {
            stream.extend(white_space(rng, read_len));
        }
        let &(text, bare) = rng.pick(VALUES);
        let start = stream.len();
        stream.extend_from_slice(text);
        values.push((
            Span {
                start,
                end: stream.len(),
            },
            bare,
        ));
        if rng.below(3) == 0 {
            stream.extend(white_space(rng, read_len));
        }
        stream.push(b'\n');
    }
    let mut cuts: Vec<usize> = (0..rng.below(5))
        .map(|_| rng.below(stream.len() + 1))
        .collect();
    cuts.sort_unstable();
    // Never inside the mark (a mark cut across files is a trigger, not plain).
    let bom = if stream.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    };
    let mut files = Vec::new();
    let mut from = 0;
    for cut in cuts {
        let cut = if cut > 0 && cut < bom { bom } else { cut };
        files.push(stream[from..cut].to_vec());
        from = cut;
    }
    files.push(stream[from..].to_vec());
    Generated { files, values }
}

/// The facts a route holds about the bytes from where `from` stands to `(file, offset)`.
fn runs_between(files: &[&[u8]], from: &ReaderState, file: usize, offset: usize) -> Vec<PlainRun> {
    let (first, mut start) = match from.input {
        Some(open) if !open.eof => (from.next_file - 1, open.offset),
        _ => (from.next_file, 0),
    };
    let mut runs = Vec::new();
    for (index, source) in files.iter().enumerate().take(file + 1).skip(first) {
        let end = if index == file { offset } else { source.len() };
        let bytes = &source[start..end];
        let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
        let tail = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(bytes.len(), |at| bytes.len() - at - 1);
        runs.push(PlainRun {
            file: index,
            len: bytes.len(),
            newlines,
            tail,
            to_end: end == source.len(),
            bom: bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        });
        start = 0;
    }
    runs
}

/// Whether a value completes in the buffer jq marks as its last, derived from the stream's layout
/// and not from the model: the last file's last read when it is short (it met the end of the
/// file), else the empty read after it; the end of input completes a bare token there.
///
/// Under `--stream` (#7987, step 9) an event completes there exactly when a value's last event
/// does: a container's events all come before its close, and its close always hands one back. One
/// more: the close event of a top-level container whose last element is a scalar is handed back by
/// the call after the read that ends on its bracket, so a container whose bracket ends the read before
/// the final buffer hands an event back in that buffer too.
fn value_in_final_buffer_of(gen: &Generated, read_len: usize, stream: bool) -> bool {
    let total: usize = gen.files.iter().map(Vec::len).sum();
    let last = gen.files.last().expect("a file");
    let tail = last
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(last.len(), |at| last.len() - at - 1);
    let short = last.is_empty() || tail % read_len != 0;
    let final_start = if short {
        total - tail % read_len
    } else {
        total
    };
    let stream_bytes: Vec<u8> = gen.files.concat();
    gen.values.iter().any(|&(span, bare)| {
        let completes = if bare { span.end } else { span.end - 1 };
        // The close of a container whose last element is a scalar: its `[path, leaf]` event and
        // its close come from one `]` or `}`, the close a call later.
        let text = &stream_bytes[span.start..span.end];
        let last_element_scalar = matches!(text[0], b'[' | b'{')
            && text[..text.len() - 1]
                .iter()
                .rev()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(|&b| !matches!(b, b'[' | b'{' | b']' | b'}'));
        let pending_close = stream
            && last_element_scalar
            && span.end == final_start
            && (final_start < total || reads_after_the_last_byte(gen, read_len) == 1);
        (bare && span.end == total)
            || (completes >= final_start && completes < total)
            || pending_close
    })
}

/// How many reads `fgets` makes after the one that takes the stream's last byte: an empty one for
/// each file after the file that holds it (they are empty), and one more when that read filled its
/// buffer or ended on a newline (the file is not at its end yet).
fn reads_after_the_last_byte(gen: &Generated, read_len: usize) -> usize {
    let Some(holder) = gen.files.iter().rposition(|file| !file.is_empty()) else {
        return 0;
    };
    let file = &gen.files[holder];
    let tail = file
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(file.len(), |at| file.len() - at - 1);
    let open_after = tail == 0 || tail % read_len == 0;
    gen.files.len() - 1 - holder + usize::from(open_after)
}

/// Where a state stands in the inputs: the open file and its read position, or the front of the
/// next file.
fn stands(state: &ReaderState) -> (usize, usize) {
    match state.input {
        Some(open) => (state.next_file - 1, open.offset),
        None => (state.next_file, 0),
    }
}

/// One generated case: `step` from the start to the end of the input, then `skip_plain` from
/// each sync point `step` stopped at to each later one, and to the end. Under `--seq` the stream is
/// [`generate_seq`]'s records, and a stretch ends at a line start, as `skip_plain` asks there.
fn check_case(seed: u64, read_len: usize) {
    check_case_in(NON_SEQ, seed, read_len);
}

fn check_case_in(mode: ReadMode, seed: u64, read_len: usize) {
    check_case_of(mode, false, seed, read_len);
}

/// [`check_case_in`], read by jq's streaming parser when `stream` (#7987, step 9): `step` is
/// [`ReaderState::step_events`], which stops only at the streaming parser's sync points.
fn check_case_of(mode: ReadMode, streaming: bool, seed: u64, read_len: usize) {
    let mut rng = Rng(seed);
    let gen = if mode.seq {
        generate_seq(&mut rng, read_len)
    } else {
        generate(&mut rng, read_len)
    };
    let profile = ReaderProfile {
        read_len,
        ..JQ_READER
    };
    let files: Vec<&[u8]> = gen.files.iter().map(Vec::as_slice).collect();
    let nfiles = files.len();
    let mut state = ReaderState::start(mode);
    // Every sync point `step` stops at before the end, and the state after the end.
    let mut stops = vec![state];
    let mut reads = Vec::new();
    let mut ended = false;
    let end = loop {
        let stop = if streaming {
            state.step_events(&files, &profile, mode, &mut |read, _| {
                assert!(
                    !matches!(read.item, Item::Fault(_)),
                    "{seed}: a plain stream"
                );
                ended |= read.item == Item::End;
            })
        } else {
            let stop = state.step(&files, &profile, mode, &mut reads);
            ended = reads.last().is_some_and(|read| read.item == Item::End);
            stop
        };
        assert_eq!(stop, Stop::Synced, "{seed}");
        if ended {
            break state;
        }
        stops.push(state);
        assert!(stops.len() < 100_000, "{seed}: no end");
    };
    if !streaming {
        // A plain stream reads as its values and then the end.
        let spans: Vec<Item> = gen
            .values
            .iter()
            .map(|&(span, _)| Item::Value(span))
            .collect();
        let items: Vec<Item> = reads.iter().map(|read| read.item).collect();
        assert_eq!(items[..items.len() - 1], spans[..], "{seed}");
        assert_eq!(items.last(), Some(&Item::End), "{seed}");
    }

    // The sync points `skip_plain` can name: the first at each place in the inputs, short of the
    // end of the last file (a stretch that reaches it goes on to the end of input).
    let mut points = vec![stops[0]];
    for pair in stops.windows(2) {
        let (file, offset) = stands(&pair[1]);
        // Under `--stream` the close event of a container that ends the last file can be handed
        // back by the call that closes it: a sync point past the last file, before the end.
        let at_end = file >= nfiles || (file + 1 == nfiles && offset == files[file].len());
        if stands(&pair[1]) != stands(&pair[0]) && !at_end && !pair[1].parser.eof {
            points.push(pair[1]);
        }
    }
    // Under `--seq` a stretch ends at a line start: the stream's byte before the point is a newline.
    let stream: Vec<u8> = files.concat();
    let line_start = |state: &ReaderState| {
        let (file, offset) = stands(state);
        let before: usize = files[..file.min(nfiles)].iter().map(|f| f.len()).sum();
        let at = before + offset;
        !mode.seq || (at > 0 && stream[at - 1] == b'\n')
    };
    // Under `--stream` a stretch does not end on the bracket of a top-level container whose last
    // element is a scalar: its closing event is pending there, and the sync point step stops at
    // is after the next read, which a stretch's facts do not name (`PlainStretch`).
    let after_pending_close = |state: &ReaderState| {
        let (file, offset) = stands(state);
        let at = files[..file.min(nfiles)]
            .iter()
            .map(|f| f.len())
            .sum::<usize>()
            + offset;
        streaming
            && gen.values.iter().any(|&(span, _)| {
                let text = &stream[span.start..span.end];
                span.end == at
                    && matches!(text[0], b'[' | b'{')
                    && text[..text.len() - 1]
                        .iter()
                        .rev()
                        .find(|b| !b.is_ascii_whitespace())
                        .is_some_and(|&b| !matches!(b, b'[' | b'{' | b']' | b'}'))
            })
    };
    let stretch_of = |runs: &[PlainRun], to_end: bool| {
        (
            runs.to_vec(),
            to_end && value_in_final_buffer_of(&gen, read_len, streaming),
        )
    };
    for (j, from) in points.iter().enumerate() {
        // To every later point, from the start and from a few others.
        if j == 0 || rng.below(4) == 0 {
            for to in points[j + 1..]
                .iter()
                .filter(|to| line_start(to) && !after_pending_close(to))
            {
                let (file, offset) = stands(to);
                let (runs, flag) = stretch_of(&runs_between(&files, from, file, offset), false);
                let stretch = PlainStretch {
                    runs: &runs,
                    files: nfiles,
                    value_in_final_buffer: flag,
                };
                assert_eq!(
                    from.skip_plain(&stretch, &profile, mode),
                    Some(*to),
                    "seed {seed}, read_len {read_len}: {from:?} -> {to:?} over {runs:?}"
                );
            }
        }
        // To the end of the input.
        let last = nfiles - 1;
        let (runs, flag) = stretch_of(&runs_between(&files, from, last, files[last].len()), true);
        let stretch = PlainStretch {
            runs: &runs,
            files: nfiles,
            value_in_final_buffer: flag,
        };
        assert_eq!(
            from.skip_plain(&stretch, &profile, mode),
            Some(end),
            "seed {seed}, read_len {read_len}: {from:?} -> the end over {runs:?} ({flag})"
        );
    }
}

/// ADR-0033: for every plain stretch, `skip_plain` reaches the state `step` reaches, from every
/// sync point to every later one and to the end of the input, over generated streams of lengths
/// around one and two reads, newlines at the read edges, values cut across files, empty files and
/// a mark; at jq's 4,095-byte read and at short reads that put many edges in a small stream.
#[test]
fn skip_plain_is_step_over_every_plain_stretch_7987() {
    for seed in 1..=400u64 {
        check_case(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), JQ_READER.read_len);
    }
    for read_len in [3, 4, 7, 16] {
        for seed in 1..=400u64 {
            check_case(
                seed.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ read_len as u64,
                read_len,
            );
        }
    }
}

/// ADR-0033 step 8: the same property under `--seq`, over plain record streams: from every sync
/// point `step` stops at (one waiting for the first RS among them, and ones inside a record at a read
/// edge or a file seam) to every later line start, and to the end of the input.
#[test]
fn skip_plain_is_step_over_every_plain_seq_stretch_7987() {
    const SEQ: ReadMode = ReadMode { seq: true };
    for seed in 1..=400u64 {
        check_case_in(
            SEQ,
            seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5e9,
            JQ_READER.read_len,
        );
    }
    for read_len in [3, 4, 7, 16] {
        for seed in 1..=400u64 {
            check_case_in(
                SEQ,
                seed.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ read_len as u64 ^ 0x5e9,
                read_len,
            );
        }
    }
}

/// ADR-0033 step 9 (#7987): the same property under `--stream`, where `step` is jq's streaming
/// parser and stops only at its sync points (not after a read that ends on the close of a top-level
/// container with an element in it, whose closing event is still pending). `skip_plain` is the
/// plain closed form: the streaming parser counts lines, columns, reads and the mark as the plain
/// one does, and holds the same state at a sync point.
#[test]
fn skip_plain_is_step_over_every_plain_stretch_under_stream_7987() {
    for seed in 1..=400u64 {
        check_case_of(
            NON_SEQ,
            true,
            seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x57e,
            JQ_READER.read_len,
        );
    }
    for read_len in [3, 4, 7, 16] {
        for seed in 1..=400u64 {
            check_case_of(
                NON_SEQ,
                true,
                seed.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ read_len as u64 ^ 0x57e,
                read_len,
            );
        }
    }
}

/// `skip_plain` refuses what it cannot answer: a `--seq` stretch that ends inside a line, a parser
/// waiting for an RS outside `--seq`, a run that does not end at a read edge, a
/// file skipped, and a stretch that does not reach the end of a file it leaves.
#[test]
fn skip_plain_refuses_what_is_not_its_closed_form_7987() {
    let start = ReaderState::start(NON_SEQ);
    let run = |file, len, newlines, tail, to_end| PlainRun {
        file,
        len,
        newlines,
        tail,
        to_end,
        bom: false,
    };
    let skip = |state: &ReaderState, runs: &[PlainRun], mode| {
        state.skip_plain(
            &PlainStretch {
                runs,
                files: 3,
                value_in_final_buffer: false,
            },
            &JQ_READER,
            mode,
        )
    };
    let good = [run(0, 10, 1, 0, false)];
    assert!(skip(&start, &good, NON_SEQ).is_some());
    // Under `--seq` a stretch ends at a line start, and outside it no parser waits for an RS.
    let seq = ReadMode { seq: true };
    assert!(skip(&ReaderState::start(seq), &good, seq).is_some());
    assert_eq!(
        skip(&ReaderState::start(seq), &[run(0, 10, 1, 3, false)], seq),
        None
    );
    assert_eq!(skip(&ReaderState::start(seq), &good, NON_SEQ), None);
    assert_eq!(skip(&start, &[run(0, 10, 1, 3, false)], NON_SEQ), None);
    assert_eq!(skip(&start, &[run(1, 10, 1, 0, false)], NON_SEQ), None);
    assert_eq!(
        skip(
            &start,
            &[run(0, 10, 1, 0, false), run(1, 2, 1, 0, false)],
            NON_SEQ
        ),
        None
    );
    assert_eq!(skip(&start, &[run(0, 10, 0, 3, false)], NON_SEQ), None);
    assert_eq!(skip(&start, &[], NON_SEQ), None);
    let after = skip(&start, &good, NON_SEQ).expect("plain");
    assert_eq!(skip(&after, &[run(1, 1, 1, 0, true)], NON_SEQ), None);
}

// ---------------------------------------------------------------------------------------------
// The read arithmetic the routes call (#7987 step 4): `LineReads` against `Fgets` one read at a
// time, as `step`'s `read_more` takes them.
// ---------------------------------------------------------------------------------------------

/// Files of `a`s and newlines whose lines run to around one and two reads, and short ones.
fn line_files(rng: &mut Rng, read_len: usize) -> Vec<Vec<u8>> {
    let lens = [
        0,
        1,
        read_len.saturating_sub(1),
        read_len,
        read_len + 1,
        2 * read_len - 1,
        2 * read_len,
        2 * read_len + 1,
    ];
    (0..=rng.below(3))
        .map(|_| {
            let mut file = Vec::new();
            for _ in 0..rng.below(5) {
                file.resize(file.len() + *rng.pick(&lens) + rng.below(2), b'a');
                if rng.below(4) != 0 {
                    file.push(b'\n');
                }
            }
            file
        })
        .collect()
}

/// Where each line's reads fall and where the read that meets a file's end starts are
/// [`LineReads`]'s closed forms of what [`Fgets`] reaches one read at a time: the reads `step`
/// takes. The routes' read formulas (`EofTail`'s, `LineCounter`'s, the `--seq` reader's) call these,
/// so this holds them to the model's own reads.
#[test]
fn line_reads_are_the_reads_step_takes_7987() {
    for read_len in [1, 2, 3, 4, 7, 16, JQ_READER.read_len] {
        let profile = ReaderProfile {
            read_len,
            ..JQ_READER
        };
        let reads = LineReads::of(&profile);
        for seed in 1..=300u64 {
            let mut rng = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ read_len as u64);
            let files = line_files(&mut rng, read_len);
            let sources: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
            let mut whole = Whole::new(&sources);
            let mut reader: Session =
                Session::resume(ReaderState::start(NON_SEQ), &whole, &profile, NON_SEQ);
            // Per file: where its last line starts, the reads of that line so far, and where the
            // read that met its end started.
            let mut line_start = 0;
            let mut line_reads = 0;
            let mut met_end = vec![None; files.len()];
            loop {
                let Ok((chunk, is_last)) = reader.read_more(&mut whole) else {
                    panic!("whole sources hold every read");
                };
                let file = reader.next_file.checked_sub(1);
                let (Some(file), Some(open)) = (file, reader.input) else {
                    assert!(is_last && chunk.is_empty(), "seed {seed}");
                    break;
                };
                let bytes = sources[file];
                let start = open.offset - chunk.len();
                if start == 0 {
                    line_start = 0;
                    line_reads = 0;
                }
                let context = format!("read_len {read_len}, seed {seed}, file {file} at {start}");
                if !chunk.is_empty() {
                    assert_eq!(reads.index(start - line_start), line_reads, "{context}");
                    let last = start + chunk.len() - 1;
                    assert_eq!(reads.index(last - line_start), line_reads, "{context}");
                    let newline = bytes[start..].iter().position(|&b| b == b'\n');
                    let end = (line_start + reads.end(start - line_start))
                        .min(newline.map_or(bytes.len(), |at| start + at + 1))
                        .min(bytes.len());
                    assert_eq!(start + chunk.len(), end, "{context}");
                    let read = Fgets::of(&bytes[start..], read_len).expect("a read");
                    assert_eq!(read.len, chunk.len(), "{context}");
                    assert_eq!(read.meets_end(read_len), open.eof, "{context}");
                    line_reads += 1;
                    if read.newline {
                        line_start = start + chunk.len();
                        line_reads = 0;
                    }
                }
                if open.eof && met_end[file].is_none() {
                    met_end[file] = Some(start);
                }
                if is_last {
                    break;
                }
            }
            for (file, bytes) in files.iter().enumerate() {
                let line_start = bytes
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(0, |at| at + 1);
                assert_eq!(
                    Some(reads.start_before(line_start, bytes.len())),
                    met_end[file],
                    "read_len {read_len}, seed {seed}, file {file}: {:?}",
                    files.iter().map(Vec::len).collect::<Vec<_>>()
                );
            }
        }
    }
}

/// The shapes `EofTail` documents, at jq's 4,095-byte read: a last line that fills its reads leaves
/// an empty read to meet the end, and one short of that is met by the read that holds its last byte.
#[test]
fn the_read_that_meets_the_end_at_4095_bytes_7987() {
    let reads = JQ_LINE_READS;
    assert_eq!(JQ_READER.read_len, 4095);
    // `1` and 4,093 spaces: one short read.
    assert_eq!(reads.start_before(0, 4094), 0);
    // 4,094 spaces and `1`: one full read, and the empty one after it.
    assert_eq!(reads.start_before(0, 4095), 4095);
    assert_eq!(reads.start_before(0, 4096), 4095);
    // After a newline the reads start again.
    assert_eq!(reads.start_before(10, 10 + 2 * 4095), 10 + 2 * 4095);
    assert_eq!(reads.start_before(10, 11 + 2 * 4095), 10 + 2 * 4095);
    assert_eq!((reads.index(4094), reads.end(4094)), (0, 4095));
    assert_eq!((reads.index(4095), reads.end(4095)), (1, 8190));
    let full = Fgets::of(&[b'a'; 5000], 4095).expect("a read");
    assert_eq!(
        full,
        Fgets {
            len: 4095,
            newline: false
        }
    );
    assert!(full.fills(4095) && !full.meets_end(4095));
    let line = Fgets::of(b"ab\ncd", 4095).expect("a read");
    assert_eq!(
        line,
        Fgets {
            len: 3,
            newline: true
        }
    );
    assert!(!line.fills(4095) && !line.meets_end(4095));
    let short = Fgets::of(b"cd", 4095).expect("a read");
    assert!(!short.fills(4095) && short.meets_end(4095));
    // A read with less room: the first of a source whose mark a route took off its text (#7569).
    assert_eq!(
        Fgets::of(&[b'a'; 5000], 4092).map(|read| read.len),
        Some(4092)
    );
    assert_eq!(Fgets::of(b"", 4095), None);
}

// ---------------------------------------------------------------------------------------------
// Step 7: a session over the windows a route holds, and the state at a line start.

/// A stream of jq-shaped pieces, faults, marks, invalid UTF-8 and NULs among them, cut into one to
/// three files: the inputs a windowed route meets.
fn edge_stream(rng: &mut Rng, read_len: usize) -> Vec<Vec<u8>> {
    const PIECES: &[&[u8]] = &[
        b"1",
        b"[1,2]",
        b"{\"a\":\"b\"}",
        b"\"str\"",
        b"true",
        b"null",
        b"-1.5e3",
        b"[]",
        b"{}",
        b"\"\xff\"",
        b"[\"\xc3(\"]",
        b"\"a\xe9b\"",
        b"}",
        b"[1 2]",
        b"tru",
        b"1}",
        b"\"abc",
        b"\x00",
        b"[1,\x002]",
        b"\xef\xbb\xbf",
        b"\xef",
        b"\xef\xbb",
        b"\x1e",
    ];
    let mut stream = Vec::new();
    if rng.below(5) == 0 {
        stream.extend_from_slice(rng.pick(&[
            &b"\xef\xbb\xbf"[..],
            b"\xef",
            b"\xef\xbb",
            b"\xef\xbf\xbd",
        ]));
    }
    for _ in 0..=rng.below(12) {
        // Mostly clean, so a fault is often late.
        if rng.below(3) == 0 {
            stream.extend_from_slice(rng.pick(PIECES));
        } else {
            stream.extend_from_slice(rng.pick(&PIECES[..9]));
        }
        stream.extend(white_space(rng, read_len));
    }
    let mut files = Vec::new();
    let mut from = 0;
    for _ in 0..rng.below(3) {
        let cut = from + rng.below(stream.len() - from + 1);
        files.push(stream[from..cut].to_vec());
        from = cut;
    }
    files.push(stream[from..].to_vec());
    files
}

/// A source that holds a growing prefix of each file, as a route's windows do: a read it does not
/// hold the bytes of is short, and the test then holds more.
struct Growing<'a> {
    files: &'a [&'a [u8]],
    held: Vec<usize>,
}

impl Source for Growing<'_> {
    fn files(&self) -> usize {
        self.files.len()
    }

    fn start_of(&self, file: usize) -> usize {
        self.files[..file].iter().map(|f| f.len()).sum()
    }

    fn held(&mut self, file: usize, offset: usize, _want: usize) -> Held<'_> {
        let end = self.held[file].max(offset);
        Held {
            bytes: &self.files[file][offset..end],
            to_end: end == self.files[file].len(),
        }
    }
}

/// ADR-0033 step 7: a [`Session`] fed the bytes of its input a window at a time, short of what a
/// read needs and then given more, answers every `input` call as it does over the files whole,
/// with the same positions, and stops at the same sync points: its place survives a short read,
/// a value in progress included.
#[test]
fn a_session_fed_windows_reads_as_over_the_whole_files_7987() {
    for read_len in [3, 7, 16, JQ_READER.read_len] {
        let profile = ReaderProfile {
            read_len,
            ..JQ_READER
        };
        for seed in 1..=300u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ read_len as u64);
            let files = edge_stream(&mut rng, read_len);
            let sources: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
            let mut whole = Vec::new();
            let stuck =
                ReaderState::start(NON_SEQ)
                    .read_to_end(&sources, &profile, NON_SEQ, |read| whole.push(read));
            let mut growing = Growing {
                files: &sources,
                held: vec![0; sources.len()],
            };
            let mut session =
                Session::resume(ReaderState::start(NON_SEQ), &growing, &profile, NON_SEQ);
            let mut windowed = Vec::new();
            let mut shorts = 0;
            let fed_stuck = loop {
                match session.step(&mut growing, &mut windowed) {
                    Stop::Short => {
                        shorts += 1;
                        let (file, _) = session.stands();
                        let file = file.min(sources.len() - 1);
                        let grow = 1 + rng.below(2 * read_len);
                        growing.held[file] = (growing.held[file] + grow).min(sources[file].len());
                    }
                    Stop::Stuck => break true,
                    Stop::Synced => {
                        assert!(session.state().is_some(), "seed {seed}");
                        if windowed.iter().any(|read: &Read| read.item == Item::End) {
                            break false;
                        }
                    }
                }
                assert!(shorts < 1_000_000, "seed {seed}: no end");
            };
            let end = windowed
                .iter()
                .position(|read| read.item == Item::End)
                .map_or(windowed.len(), |at| at + 1);
            windowed.truncate(end);
            assert_eq!(fed_stuck, stuck, "seed {seed}, read_len {read_len}");
            assert_eq!(
                windowed, whole,
                "seed {seed}, read_len {read_len}: {files:?}"
            );
        }
    }
}

/// ADR-0033 step 7: at the byte after a newline of a file's own bytes that no value holds, before
/// any fault, [`ReaderState::at_line_start`] of the file, the offset and the two newline counts is
/// the state [`ReaderState::step`] stops at there, over plain streams and over streams with marks,
/// invalid UTF-8 and faults after the point.
#[test]
fn at_line_start_is_the_state_step_stops_at_after_a_newline_7987() {
    at_line_start_holds(false);
}

/// ADR-0033 step 9 (#7987): [`ReaderState::at_line_start`] is the state jq's streaming parser
/// stops at there too ([`ReaderState::step_events`]): a newline after the close of a top-level
/// container is scanned after its pending closing event, in the same read, so the byte after it
/// is a sync point of the streaming parser, with the plain one's state.
#[test]
fn at_line_start_is_the_state_the_streaming_step_stops_at_7987() {
    at_line_start_holds(true);
}

fn at_line_start_holds(streaming: bool) {
    let mut checked = 0;
    for read_len in [3, 7, 16, JQ_READER.read_len] {
        let profile = ReaderProfile {
            read_len,
            ..JQ_READER
        };
        for seed in 1..=400u64 {
            let mut rng = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ read_len as u64);
            let files = if seed % 2 == 0 {
                generate(&mut rng, read_len).files
            } else {
                edge_stream(&mut rng, read_len)
            };
            let sources: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
            let mut state = ReaderState::start(NON_SEQ);
            let mut reads = Vec::new();
            let mut over = false;
            loop {
                let was = stands(&state);
                let stop = if streaming {
                    state.step_events(&sources, &profile, NON_SEQ, &mut |read, _| {
                        over |= matches!(read.item, Item::Fault(_) | Item::End);
                    })
                } else {
                    let stop = state.step(&sources, &profile, NON_SEQ, &mut reads);
                    over = reads
                        .iter()
                        .any(|read| matches!(read.item, Item::Fault(_) | Item::End));
                    stop
                };
                if stop == Stop::Stuck || over {
                    break;
                }
                let (file, offset) = stands(&state);
                let Some(bytes) = sources.get(file) else {
                    break;
                };
                // Right after the read that ended at the newline: a read that then finds the file's
                // end stands there too, past the sync point.
                if (file, offset) == was
                    || offset == 0
                    || bytes[offset - 1] != b'\n'
                    || state.input.is_none()
                {
                    continue;
                }
                let count = |bytes: &[u8]| bytes.iter().filter(|&&b| b == b'\n').count();
                let before: usize = sources[..file].iter().map(|f| count(f)).sum();
                let file_lines = count(&bytes[..offset]);
                assert_eq!(
                    ReaderState::at_line_start(file, offset, file_lines, before + file_lines),
                    state,
                    "seed {seed}, read_len {read_len}, file {file} at {offset}: {files:?}"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 1_000, "{checked}");
}

/// A `--seq` stream of records, record separators where no record starts (inside strings, after a
/// number), faults, NULs, invalid UTF-8, bytes before the first RS and marks, cut into one to three
/// files: the inputs the `--seq` routes meet (#7987, step 8).
fn seq_edge_stream(rng: &mut Rng, read_len: usize) -> Vec<Vec<u8>> {
    const PIECES: &[&[u8]] = &[
        b"\x1e1\n",
        b"\x1e[1,2]\n",
        b"\x1e{\"a\":\"b\"}\n",
        b"\x1e\"str\"\n",
        b"\x1etrue\n",
        b"\x1e",
        b"\n",
        b"1",
        b"\"\x1e\"",
        b"\x1e\"\xff\"\n",
        b"}",
        b"[1 2]",
        b"tru",
        b"\"abc",
        b"\x00",
        b"[1,\x002]",
        b"\xef\xbb\xbf",
        b"\xef",
        b"garbage",
    ];
    let mut stream = Vec::new();
    if rng.below(5) == 0 {
        stream.extend_from_slice(rng.pick(&[&b"\xef\xbb\xbf"[..], b"\xef", b"x\n", b"\n"]));
    }
    for _ in 0..=rng.below(14) {
        // Mostly records, so an edge is often late.
        if rng.below(3) == 0 {
            stream.extend_from_slice(rng.pick(PIECES));
        } else {
            stream.extend_from_slice(rng.pick(&PIECES[..5]));
        }
        if rng.below(3) == 0 {
            stream.extend(white_space(rng, read_len));
        }
    }
    let mut files = Vec::new();
    let mut from = 0;
    for _ in 0..rng.below(3) {
        let cut = from + rng.below(stream.len() - from + 1);
        files.push(stream[from..cut].to_vec());
        from = cut;
    }
    files.push(stream[from..].to_vec());
    files
}

/// ADR-0033 step 8: under `--seq`, at the byte after a newline of a file's own bytes where `step`
/// stops at a sync point with the mark decided, [`ReaderState::at_seq_line_start`] of the file, the
/// offset, the two newline counts and whether no RS came before is the state `step` stops at, after
/// faults too (a `--seq` parser keeps the rest of a read after one).
#[test]
fn at_seq_line_start_is_the_state_step_stops_at_after_a_newline_7987() {
    const SEQ: ReadMode = ReadMode { seq: true };
    let (mut checked, mut waiting, mut after_fault) = (0, 0, 0);
    for read_len in [3, 7, 16, JQ_READER.read_len] {
        let profile = ReaderProfile {
            read_len,
            ..JQ_READER
        };
        for seed in 1..=500u64 {
            let mut rng = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ read_len as u64 ^ 0x5e9);
            let files = if seed % 3 == 0 {
                generate_seq(&mut rng, read_len).files
            } else {
                seq_edge_stream(&mut rng, read_len)
            };
            let sources: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
            let stream = files.concat();
            let mut state = ReaderState::start(SEQ);
            let mut reads = Vec::new();
            for _ in 0..100_000 {
                let was = stands(&state);
                assert_eq!(
                    state.step(&sources, &profile, SEQ, &mut reads),
                    Stop::Synced
                );
                if reads.iter().any(|read| read.item == Item::End) {
                    break;
                }
                let (file, offset) = stands(&state);
                let Some(bytes) = sources.get(file) else {
                    break;
                };
                if (file, offset) == was
                    || offset == 0
                    || bytes[offset - 1] != b'\n'
                    || state.input.is_none()
                    || state.parser.bom != BOM_DONE
                    || state.parser.eof
                {
                    continue;
                }
                let count = |bytes: &[u8]| bytes.iter().filter(|&&b| b == b'\n').count();
                let before: usize = sources[..file].iter().map(|f| count(f)).sum();
                let at: usize = sources[..file].iter().map(|f| f.len()).sum::<usize>() + offset;
                let file_lines = count(&bytes[..offset]);
                let no_rs = !stream[..at].contains(&0x1e);
                assert_eq!(
                    ReaderState::at_seq_line_start(
                        file,
                        offset,
                        file_lines,
                        before + file_lines,
                        no_rs
                    ),
                    state,
                    "seed {seed}, read_len {read_len}, file {file} at {offset}: {files:?}"
                );
                checked += 1;
                waiting += usize::from(no_rs);
                after_fault +=
                    usize::from(reads.iter().any(|read| matches!(read.item, Item::Fault(_))));
            }
        }
    }
    assert!(
        checked > 5_000 && waiting > 100 && after_fault > 1_000,
        "{checked} {waiting} {after_fault}"
    );
}

/// ADR-0033 step 8: [`ReaderState::at_seq_line_start`], which the windowed `--seq` routes enter the
/// model with after plain records, is `skip_plain`'s closed form from the file's front over the
/// file's plain records before the point, whatever the counts: the routes' entry and the property
/// test above are one rule.
#[test]
fn at_seq_line_start_is_skip_plain_from_the_files_front_7987() {
    const SEQ: ReadMode = ReadMode { seq: true };
    let mut rng = Rng(0x5e9_7987);
    for _ in 0..2_000 {
        let file = rng.below(4);
        let files = file + 1 + rng.below(3);
        let before = rng.below(50);
        let lines = 1 + rng.below(1_000);
        // A record is at least `RS`, a byte and a newline.
        let offset = 3 * lines + rng.below(100_000);
        let front = ParserSync {
            line: before + 1,
            last_ch_was_ws: true,
            waiting_for_rs: before == 0,
            bom: if before == 0 && file == 0 {
                0
            } else {
                BOM_DONE
            },
            ..ParserSync::start(true)
        };
        let run = PlainRun {
            file,
            len: offset,
            newlines: lines,
            tail: 0,
            to_end: false,
            bom: false,
        };
        let stretch = PlainStretch {
            runs: &[run],
            files,
            value_in_final_buffer: false,
        };
        assert_eq!(
            ReaderState::at_file_front(file, front).skip_plain(&stretch, &JQ_READER, SEQ),
            Some(ReaderState::at_seq_line_start(
                file,
                offset,
                lines,
                before + lines,
                false
            )),
            "file {file} of {files}, {before} lines before, {lines} lines to {offset}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The streaming parser against jq 1.7.1's own C parser (#7987, step 9).
// ---------------------------------------------------------------------------------------------

/// The streaming model against the vendored jq 1.7.1 C reader over generated streams, from a case
/// file the oracle's machinery wrote (`STREAM_ORACLE=cases.jsonl`, `STREAM_ORACLE_SEQ=1` for
/// `--seq`, `STREAM_ORACLE_ERRORS=1` for `--stream-errors`): one JSON line per case, its files in
/// hex and every answer jq's `jq_util_input_next_input` gave, `["V"|"E", text, filename, line]`.
/// The scratch tool that writes it applies the oracle's sync-point patch to the vendored
/// `jv_parse.c` and drives it with the oracle's `PortReader` (the PR for #7987 step 9 has the
/// counts). It prints a census of the cases that differ and fails on any outside E2's NUL.
#[test]
#[ignore = "reads a case file written by the vendored C reader; set STREAM_ORACLE"]
fn the_streaming_parser_reads_as_jq_1_7_1s_own_7987() {
    let Some(path) = std::env::var_os("STREAM_ORACLE") else {
        return;
    };
    let mode = ReadMode {
        seq: std::env::var_os("STREAM_ORACLE_SEQ").is_some(),
    };
    let errors = std::env::var_os("STREAM_ORACLE_ERRORS").is_some();
    // `STREAM_ORACLE_PURE=1`: jq 1.7.1 without the profile's `--seq` exception (#7718), which jq
    // 1.7.1's `--seq` streams then show whole.
    let profile = ReaderProfile {
        seq_reads_every_record: std::env::var_os("STREAM_ORACLE_PURE").is_none(),
        ..JQ_READER
    };
    let text = std::fs::read_to_string(path).expect("the case file");
    let (mut same, mut differ, mut nul, mut items) = (0usize, 0usize, 0usize, 0usize);
    let (mut payload, mut nul_prefix) = (0usize, 0usize);
    // An answer that is a fault: raised, or a `--stream-errors` value `["message", path]`.
    let is_fault = |item: &String| item.starts_with("E ") || item.starts_with("V [\"");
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
        let sources: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
        let stream: Vec<u8> = files.concat();
        let mut state = ReaderState::start(mode);
        let mut got: Vec<String> = Vec::new();
        let mut ended = false;
        while !ended && got.len() < 3000 {
            state.step_events(&sources, &profile, mode, &mut |read, parser| {
                if ended || got.len() >= 3000 {
                    return;
                }
                let (kind, text) = match read.item {
                    Item::End => {
                        ended = true;
                        return;
                    }
                    Item::Fault(fault) if !errors || fault.place == FaultPlace::Bom => {
                        ("E", fault.message())
                    }
                    item => (
                        "V",
                        event_value(&stream, item, parser)
                            .expect("an event or a fault")
                            .to_json(),
                    ),
                };
                let file = read
                    .at
                    .file
                    .map_or_else(|| String::from("null"), |file| format!("f{file}"));
                got.push(format!("{kind} {text} {file} {}", read.at.line));
            });
        }
        items += want.len();
        if got == want {
            same += 1;
        } else if stream.contains(&0) {
            // E2: the NUL is jq master's `Invalid character` where 1.7.1 reads it into a token
            // (or cuts a newline-less read at it); the answers before the first fault agree.
            nul += 1;
            let first = |items: &[String]| items.iter().position(is_fault).unwrap_or(items.len());
            let before = first(&got).min(first(&want));
            if got[..before.min(got.len())] == want[..before.min(want.len())] {
                nul_prefix += 1;
            } else if std::env::var_os("STREAM_ORACLE_SHOW").is_some() {
                let at = got.iter().zip(&want).take_while(|(a, b)| a == b).count();
                eprintln!(
                    "NUL case {:?}: model {:?} / jq {:?}",
                    String::from_utf8_lossy(&stream),
                    got.get(at),
                    want.get(at)
                );
            }
        } else if stream
            .windows(4)
            .any(|w| w[..3] == *b"nan" && w[3].is_ascii_digit())
        {
            // #7522: a NaN with a payload (`nan1`) is refused, as in jq 1.8.
            payload += 1;
        } else {
            differ += 1;
            if shown < 5 {
                shown += 1;
                let at = got.iter().zip(&want).take_while(|(a, b)| a == b).count();
                eprintln!(
                    "case {:?}\n  first difference at {at}: model {:?} / jq {:?}",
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
        "same {same}, differ {differ}, differ with a NUL (E2) {nul} (equal before the first \
         fault: {nul_prefix}), with a NaN payload (#7522) {payload}, jq items {items}"
    );
    assert_eq!(differ, 0);
}

/// #8123: after a mark that breaks off, the profile's reading of every `--seq` record (#7718) is jq
/// 1.8.2's, wipe included: the last buffer's record is read as not the last, and the empty read
/// after it, whose call begins with `parser_reset`, wipes what it leaves open. Without the mark the
/// reading is the plain exception, and with no RS jq 1.7.1 reads the record itself (its own
/// answer, the warning). Each row is what both releases, or the one the profile follows, print
/// (`--seq -c .`, captured from `/usr/bin/jq` 1.7.1 and `/opt/homebrew/bin/jq` 1.8.2).
#[test]
fn a_broken_marks_last_record_is_read_as_jq_1_8_2_reads_it_8123() {
    const SEQ: ReadMode = ReadMode { seq: true };
    let answers = |text: &[u8]| -> Vec<String> {
        let mut reads = Vec::new();
        ReaderState::start(SEQ).read_to_end(&[text], &JQ_READER, SEQ, |read| reads.push(read));
        reads
            .iter()
            .map(|read| match read.item {
                Item::Value(span) => {
                    String::from_utf8_lossy(&text[span.start..span.end]).into_owned()
                }
                Item::Fault(fault) => fault.message(),
                Item::End => String::from("end"),
            })
            .collect()
    };
    // Both releases: `1` alone.
    assert_eq!(answers(b"\xef\xbb\x1e1\n\x1e2"), ["1", "end"]);
    assert_eq!(answers(b"\xef\xbb\x1e[1]\n\x1e{\"a\":"), ["[1]", "end"]);
    assert_eq!(answers(b"\xef\xbb\x1e[1]\n\x1e\"ab"), ["[1]", "end"]);
    // The exception without a mark (jq 1.8.2), and with one when the record completes.
    assert_eq!(
        answers(b"\x1e1\n\x1e2"),
        [
            "1",
            "Potentially truncated top-level numeric value at EOF at line 2, column 2",
            "end"
        ]
    );
    assert_eq!(answers(b"\xef\x1e1\n\x1e[1,2]"), ["1", "[1,2]", "end"]);
    // No RS: jq 1.7.1's own reading (jq 1.8.2's extra call wipes the `2`).
    assert_eq!(
        answers(b"\xef\xbb1 2"),
        [
            "1",
            "Potentially truncated top-level numeric value at EOF at line 1, column 3",
            "end"
        ]
    );
}
