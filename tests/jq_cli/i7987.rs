//! #7987 step 6: the default route (a program that reads no `input`, `inputs` or
//! `input_line_number`, over JSON read whole) enters ADR-0033's model of jq 1.7.1's reader on its
//! triggers and hands back to the semi-index at the next sync point. Step 7: so do the routes that
//! read a window at a time, and a long pipe's lazy route reads a mark that breaks off with it.
//!
//! Every expected output was captured from jq 1.7.1 (`/usr/bin/jq`); jq 1.8.2
//! (`/opt/homebrew/bin/jq`) prints the same on every row. The one row that pins `succinctly jq`'s
//! own answer says so, with the rule it follows.

use anyhow::Result;

use crate::{small_window, spawn_with_signal_retry, succinctly_bin};

/// `succinctly jq ARGS` in `dir`, with standard input `stdin` and `env` set: (stdout, stderr,
/// status).
fn run(
    dir: &std::path::Path,
    args: &[&str],
    stdin: &[u8],
    env: &[(&str, &str)],
) -> Result<(String, String, i32)> {
    let (output, code) = spawn_with_signal_retry(
        || {
            let mut command = std::process::Command::new(succinctly_bin());
            command.arg("jq").args(args).current_dir(dir);
            for &(key, value) in env {
                command.env(key, value);
            }
            command
        },
        Some(stdin),
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        code,
    ))
}

/// One row: the files (`(name, bytes)`, none for standard input), the arguments before them, what
/// standard input holds, and jq's (stdout, stderr, status).
type Row = (
    &'static [(&'static str, &'static [u8])],
    &'static [&'static str],
    &'static [u8],
    (&'static str, &'static str, i32),
);

static ROWS: &[Row] = &[
    // #5804 retired on the default route: a mark that breaks off is jq's `Malformed BOM`, where
    // the route used to word the first read as a numeric literal.
    (
        &[],
        &["."],
        b"\xef\xbf\xbd1",
        ("", "jq: parse error: Malformed BOM\n", 5),
    ),
    (
        &[("f.json", b"\xef\xbb1\n[2]\n")],
        &["-c", "."],
        b"",
        ("", "jq: parse error: Malformed BOM\n", 5),
    ),
    // A mark cut across files is skipped as jq skips it, and the model hands back after the read
    // that completes it.
    (
        &[("m0.json", b"\xef"), ("m1.json", b"\xbb\xbf[1]\n2\n")],
        &["-c", "."],
        b"",
        ("[1]\n2\n", "", 0),
    ),
    // A fault: the model reads the file it is in, so a malformed value there that `.` would have
    // printed unread is jq's fault, and nothing after it is printed.
    (
        &[("v.json", b"[]\n{} \"a\\x\" }\n")],
        &["-c", "."],
        b"",
        (
            "[]\n{}\n",
            "jq: parse error: Invalid escape at line 2, column 8\n",
            5,
        ),
    ),
    // Invalid UTF-8: the model reads the line it is on and validates it as jq's parser does.
    (
        &[("r1.json", b"1\n\"\xff\" \"a\\x\"\n2\n")],
        &["-c", "."],
        b"",
        (
            "1\n\"\u{fffd}\"\n",
            "jq: parse error: Invalid escape at line 2, column 9\n",
            5,
        ),
    ),
    // Several substituted lines, each a region, with the positions of the values between them and
    // the fault after them jq's.
    (
        &[("u.json", b"\"\xff\"\n1\n\"a\xfeb\" 2\n[3]\n\"\xe9\"\n}\n")],
        &["-c", "error(tojson)"],
        b"",
        (
            "",
            concat!(
                "jq: error (at u.json:1): \"\u{fffd}\"\n",
                "jq: error (at u.json:2): 1\n",
                "jq: error (at u.json:3): \"a\u{fffd}b\"\n",
                "jq: error (at u.json:3): 2\n",
                "jq: error (at u.json:4): [3]\n",
                "jq: error (at u.json:5): \"\u{fffd}\"\n",
                "jq: parse error: Unmatched '}' at line 6, column 1\n",
            ),
            5,
        ),
    ),
    // jq names the first fault of its input, which here is in a file before the one the route met
    // its fault in: the model reads the stream from its start for it.
    (
        &[("e0.json", b"\"a\\x\"\n"), ("e1.json", b"}\n")],
        &["-c", "."],
        b"",
        (
            // Not jq's stdout (jq prints nothing): `.` prints a value of an earlier file without
            // reading it (#3035, the #2103 amendment's lazy validation).
            "\"a\\x\"\n",
            "jq: parse error: Invalid escape at line 1, column 5\n",
            5,
        ),
    ),
];

#[test]
fn the_default_route_reads_its_edges_through_the_reader_model_7987() -> Result<()> {
    for &(files, args, stdin, want) in ROWS {
        let dir = tempfile::tempdir()?;
        let mut argv: Vec<&str> = args.to_vec();
        for &(name, bytes) in files {
            std::fs::write(dir.path().join(name), bytes)?;
            argv.push(name);
        }
        let got = run(dir.path(), &argv, stdin, &[])?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            want,
            "{args:?} {files:?}"
        );
    }
    Ok(())
}

/// The model hands back at the next sync point: past the substituted line the semi-index reads on,
/// so a malformed value it prints without reading is not diagnosed (#3035), as it is not far from
/// any trigger. jq 1.7.1 says `Invalid escape at line 2, column 5` and prints only the first value.
#[test]
fn the_semi_index_reads_on_after_the_hand_back_7987() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("r2.json"), b"\"\xff\"\n\"a\\x\"\n")?;
    let got = run(dir.path(), &["-c", ".", "r2.json"], b"", &[])?;
    assert_eq!(got, ("\"\u{fffd}\"\n\"a\\x\"\n".into(), String::new(), 0));
    Ok(())
}

/// `SUCCINCTLY_READER_MODEL=0` selects the deciders the model replaces (ADR-0033: two readers until
/// step 10), so the route words the broken mark as it did before (#5804).
#[test]
fn the_switch_selects_the_old_reader_on_the_default_route_7987() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let got = run(
        dir.path(),
        &["."],
        b"\xef\xbf\xbd1",
        &[("SUCCINCTLY_READER_MODEL", "0")],
    )?;
    assert_eq!(
        got,
        (
            String::new(),
            "jq: parse error: Invalid numeric literal at EOF at line 1, column 4\n".into(),
            5
        )
    );
    Ok(())
}

/// Step 7's fixture: `lines` records `{"id":N,"name":"userN"}` from `start`, one a line.
fn records(start: usize, lines: usize) -> Vec<u8> {
    (start..start + lines)
        .flat_map(|i| format!("{{\"id\":{i},\"name\":\"user{i}\"}}\n").into_bytes())
        .collect()
}

/// The records each side of an edge: about 170 KiB a side, so a file of both is past the four
/// windows the windowed routes take ([`small_window::MIN_BYTES`] in a debug build), a pipe past their
/// two, and a pipe past the 256 KiB a lazy route reads first.
const SIDE: usize = 6000;

/// `succinctly jq ARGS` over `input` as a file (`stdin` false) or a pipe, with the small window of a
/// debug build, `env` set and the windowed routes it took: (stdout, stderr, status, routes).
fn run_windowed(
    input: &[u8],
    args: &[&str],
    stdin: bool,
    env: &[(&str, &str)],
) -> Result<(String, String, i32, String)> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("routes.log");
    let mut argv: Vec<&str> = args.to_vec();
    if !stdin {
        std::fs::write(dir.path().join("in.json"), input)?;
        argv.push("in.json");
    }
    let mut env = env.to_vec();
    let window = small_window::WINDOW.to_string();
    if cfg!(debug_assertions) {
        env.push((small_window::ENV, &window));
    }
    let log_path = log.to_string_lossy().into_owned();
    env.push(("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", &log_path));
    let (out, err, code) = run(dir.path(), &argv, if stdin { input } else { b"" }, &env)?;
    let routes = std::fs::read_to_string(&log).unwrap_or_default();
    Ok((out, err, code, routes))
}

/// #5804 retired on the routes that read a window at a time (step 7): the default route over a file
/// of four windows or more and over a pipe of two, where the stream's fault is read by the model
/// from its start (by position over a file, by the thread that certifies each window over a pipe),
/// and a long pipe's or file's lazy route, which reads the broken mark from the front it read. Every
/// row is jq 1.7.1's (1.8.2 agrees): `printf '\xef\xbf\xbd1\n'` and 12,000 records.
#[test]
fn a_mark_that_breaks_off_is_malformed_on_the_windowed_and_lazy_routes_7987() -> Result<()> {
    let input = [&b"\xef\xbf\xbd1\n"[..], &records(0, 2 * SIDE)].concat();
    assert!(input.len() >= small_window::MIN_BYTES);
    for stdin in [false, true] {
        let name = if stdin { "<stdin>" } else { "in.json" };
        let rows: [(&[&str], String, String, i32, bool); 4] = [
            (
                &["-c", "."],
                String::new(),
                "jq: parse error: Malformed BOM\n".into(),
                5,
                true,
            ),
            (
                &["-c", ".a?"],
                String::new(),
                "jq: parse error: Malformed BOM\n".into(),
                5,
                true,
            ),
            (
                &["-c", "-n", "[inputs]|length"],
                String::new(),
                format!("jq: error (at {name}:1): Malformed BOM\n"),
                5,
                false,
            ),
            (
                &[
                    "-c",
                    "-n",
                    "[limit(3; repeat(try input catch [., input_line_number]))]",
                ],
                "[[\"Malformed BOM\",1],[\"Malformed BOM\",1],[\"Malformed BOM\",1]]\n".into(),
                String::new(),
                0,
                false,
            ),
        ];
        for (args, out, err, code, windowed) in rows {
            let got = run_windowed(&input, args, stdin, &[])?;
            assert_eq!(
                (&got.0, &got.1, got.2),
                (&out, &err, code),
                "{args:?} stdin {stdin}"
            );
            if windowed {
                assert_eq!(
                    got.3, "plain\n",
                    "{args:?} stdin {stdin}: the windowed route"
                );
            }
        }
    }
    Ok(())
}

/// Step 7: a windowed window with invalid UTF-8 in it is read as step 6 reads a file read whole: the
/// model is entered at the line start before the substituted byte, reads the values there and
/// validates them as jq's parser does (ADR-0033 decision 3), so a malformed value on that line is
/// jq's fault where the windows used to print past it unread (`.a?` reads no array). jq 1.7.1's
/// answers (1.8.2 agrees), over a file and over a pipe.
#[test]
fn a_substituted_line_in_a_window_is_read_by_the_model_7987() -> Result<()> {
    let nulls = "null\n".repeat(SIDE);
    let rows: [(&[u8], String, String); 2] = [
        (
            b"[\"\xff\",]\n",
            nulls.clone(),
            format!(
                "jq: parse error: Expected another array element at line {}, column 6\n",
                SIDE + 1
            ),
        ),
        (
            b"{\"a\":\"\xe9\"} [1 2]\n",
            format!("{nulls}\"\u{fffd}\"\n"),
            format!(
                "jq: parse error: Expected separator between values at line {}, column 15\n",
                SIDE + 1
            ),
        ),
    ];
    for (edge, out, err) in rows {
        let input = [records(0, SIDE), edge.to_vec(), records(SIDE, SIDE)].concat();
        for stdin in [false, true] {
            let got = run_windowed(&input, &["-c", ".a?"], stdin, &[])?;
            assert_eq!(
                (&got.0, &got.1, got.2, got.3.as_str()),
                (&out, &err, 5, "plain\n"),
                "{edge:?} stdin {stdin}"
            );
        }
    }
    Ok(())
}

/// A substituted byte on the stream's first line, before a document that runs on to the next line
/// and faults there: the window holding the first line leaves that document to the next, which
/// starts on the same line again, and the line's value is the one window's, read once (the
/// differential's first draft of step 7 printed it twice). jq 1.7.1 (1.8.2 agrees), file and pipe.
#[test]
fn a_value_before_a_document_the_next_window_reads_is_read_once_7987() -> Result<()> {
    let input = [&b"\"a\xe9\" [1,\n2,}\n"[..], &records(0, 2 * SIDE)].concat();
    for stdin in [false, true] {
        let got = run_windowed(&input, &["-c", "."], stdin, &[])?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2, got.3.as_str()),
            (
                "\"a\u{fffd}\"\n",
                "jq: parse error: Unmatched '}' at line 2, column 3\n",
                5,
                "plain\n"
            ),
            "stdin {stdin}"
        );
    }
    Ok(())
}

/// `SUCCINCTLY_READER_MODEL=0` keeps the old deciders on the windowed routes too: the broken mark is
/// worded as the numeric literal the splitter met (#5804), and the substituted line is printed past
/// unread, as before step 7.
#[test]
fn the_switch_selects_the_old_reader_on_the_windowed_routes_7987() -> Result<()> {
    let off = [("SUCCINCTLY_READER_MODEL", "0")];
    let mark = [&b"\xef\xbf\xbd1\n"[..], &records(0, 2 * SIDE)].concat();
    for stdin in [false, true] {
        let got = run_windowed(&mark, &["-c", "."], stdin, &off)?;
        assert_eq!(
            (got.1.as_str(), got.2, got.3.as_str()),
            (
                "jq: parse error: Invalid numeric literal at line 2, column 0\n",
                5,
                "plain\n"
            ),
            "stdin {stdin}"
        );
    }
    let line = [
        records(0, SIDE),
        b"[\"\xff\",]\n".to_vec(),
        records(SIDE, SIDE),
    ]
    .concat();
    let got = run_windowed(&line, &["-c", ".a?"], false, &off)?;
    assert_eq!((got.1.as_str(), got.2), ("", 0));
    assert_eq!(got.0.lines().count(), 2 * SIDE);
    Ok(())
}

/// Step 7b's sweep: every `input` to the end, each fault caught with where the reader stood.
const SWEEP: &str = "[label $s | foreach range(1; 1e6) as $i (null; try [input, input_line_number, \
                     input_filename] catch (if . == \"No more inputs\" or . == \"break\" then break $s \
                     else \"E:\\(.)@\\(input_line_number)@\\(input_filename)\" end))] \
                     | [length, map(strings), .[-1]]";

/// Step 7b: a lone source past its front (a file, and a pipe) meets its faults on the lazy route, and
/// jq's reader model reads each from the last sync point before it to the next one after, where the
/// lazy scan goes on. The reads a fault drops (`6 } 7`, `1 tru`) and the line breaks jq's parser then
/// never counts are the model's, so every fault after the first is placed as jq places it, where the
/// eager reader that took the rest of the stream counted the dropped line breaks. A fault on a line
/// with invalid UTF-8 is read over the bytes as read. jq 1.7.1's answers (1.8.2 agrees).
#[test]
fn a_lone_source_reads_on_past_its_faults_through_the_model_7987() -> Result<()> {
    let input = [
        records(0, 2 * SIDE),
        b"}\n".to_vec(),
        records(2 * SIDE, 10),
        b"[4,\n5]\n6 } 7\n".to_vec(),
        records(2 * SIDE + 10, SIDE),
        b"{\"a\":\"\xe9\" 1}\n".to_vec(),
        records(3 * SIDE + 10, 10),
        b"1 tru\n9\n".to_vec(),
    ]
    .concat();
    for stdin in [false, true] {
        let name = if stdin { "<stdin>" } else { "in.json" };
        let got = run_windowed(&input, &["-c", "-n", SWEEP], stdin, &[])?;
        let want = format!(
            "[18028,[\"E:Unmatched '}}' at line 12001, column 1@12001@{name}\",\
             \"E:Unmatched '}}' at line 12013, column 3@12014@{name}\",\
             \"E:Expected separator between values at line 18013, column 11@18015@{name}\",\
             \"E:Invalid literal at line 18024, column 0@18026@{name}\"],[9,18027,\"{name}\"]]\n"
        );
        assert_eq!(
            (got.0, got.1, got.2),
            (want, String::new(), 0),
            "stdin {stdin}"
        );
    }
    Ok(())
}

/// Step 7b: several files on the lazy route, a fault in the second and two in the third. The model
/// hands back to the scan after each, and the line breaks the faults dropped from jq's parser's count
/// carry into the next file, which has its own reads. jq 1.7.1's answer (1.8.2 agrees).
#[test]
fn several_files_carry_the_reader_across_their_faults_7987() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let files: [(&str, Vec<u8>); 3] = [
        ("a.json", records(0, SIDE)),
        (
            "b.json",
            [
                records(SIDE, SIDE),
                b"}\n".to_vec(),
                records(2 * SIDE, 10),
                b"6 } 7\n".to_vec(),
                records(2 * SIDE + 10, SIDE),
            ]
            .concat(),
        ),
        (
            "c.json",
            [
                records(3 * SIDE + 10, SIDE),
                b"[1 2]\n".to_vec(),
                records(4 * SIDE + 10, 5),
                b"nul".to_vec(),
            ]
            .concat(),
        ),
    ];
    for (name, bytes) in &files {
        std::fs::write(dir.path().join(name), bytes)?;
    }
    let window = small_window::WINDOW.to_string();
    let log = dir.path().join("routes.log");
    let log_path = log.to_string_lossy().into_owned();
    let mut env = vec![("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", log_path.as_str())];
    if cfg!(debug_assertions) {
        env.push((small_window::ENV, &window));
    }
    let want = "[24020,[\"E:Unmatched '}' at line 12001, column 1@6001@b.json\",\
                \"E:Unmatched '}' at line 12011, column 3@6012@b.json\",\
                \"E:Expected separator between values at line 24011, column 5@6001@c.json\",\
                \"E:Invalid literal at EOF at line 24016, column 3@6006@c.json\"],\
                \"E:Invalid literal at EOF at line 24016, column 3@6006@c.json\"]\n";
    let args = ["-c", "-n", SWEEP, "a.json", "b.json", "c.json"];
    let got = run(dir.path(), &args, b"", &env)?;
    assert_eq!(got, (want.to_owned(), String::new(), 0));
    if cfg!(debug_assertions) {
        assert_eq!(
            std::fs::read_to_string(&log)?,
            "inputs\n",
            "the several files' lazy route"
        );
    }
    // `SUCCINCTLY_READER_MODEL=0` keeps the eager reader that took the rest of the stream at the
    // first fault, which counted the line breaks jq's parser never reads.
    env.push(("SUCCINCTLY_READER_MODEL", "0"));
    let got = run(dir.path(), &args, b"", &env)?;
    assert!(
        got.0.contains("at line 12012, column 3@6012@b.json"),
        "{}",
        got.0
    );
    Ok(())
}

/// `SUCCINCTLY_READER_MODEL=0` keeps the old reader on a lone source's lazy route too: the eager
/// reader takes the rest of the stream at the first fault and places the later ones by the line
/// breaks in the text, the dropped ones included. With the model on, jq 1.7.1's line (1.8.2 agrees).
#[test]
fn the_switch_selects_the_old_reader_past_a_lone_sources_fault_7987() -> Result<()> {
    let input = [
        records(0, 2 * SIDE),
        b"}\n".to_vec(),
        records(2 * SIDE, 10),
        b"6 } 7\n".to_vec(),
        records(2 * SIDE + 10, 10),
    ]
    .concat();
    let off = [("SUCCINCTLY_READER_MODEL", "0")];
    let got = run_windowed(&input, &["-c", "-n", SWEEP], false, &off)?;
    assert!(
        got.0.contains("at line 12012, column 3@12012@in.json"),
        "{}",
        got.0
    );
    let got = run_windowed(&input, &["-c", "-n", SWEEP], false, &[])?;
    assert!(
        got.0.contains("at line 12011, column 3@12012@in.json"),
        "{}",
        got.0
    );
    Ok(())
}

/// `count` `--seq` records of RFC 7464's own framing from `start`, as [`records`]' lines.
fn seq_records(start: usize, count: usize) -> Vec<u8> {
    (start..start + count)
        .flat_map(|i| format!("\x1e{{\"id\":{i},\"name\":\"user{i}\"}}\n").into_bytes())
        .collect()
}

/// A program that prints the records' every 3,000th value and whatever is not a record.
const SEQ_PICK: &str = "select(type != \"object\" or .id % 3000 == 0)";

/// The records with these ids as `--seq` prints them, each after the RS it writes.
fn seq_picked(ids: &[usize]) -> String {
    ids.iter()
        .map(|i| format!("\x1e{{\"id\":{i},\"name\":\"user{i}\"}}\n"))
        .collect()
}

/// Step 8: the windowed `--seq` routes (a lone file of 4 KiB or more in a debug build, a pipe past
/// two windows) read what is not RFC 7464's own framing through the reader model in its `--seq`
/// mode, from the last sync point before it, and go on with the plain records after it: bytes before
/// the first RS, a mark that breaks off, faults that do not resync, an RS inside a string, invalid
/// UTF-8, a stream with no RS at all. Every row is jq 1.7.1's (1.8.2 prints the same), over a file
/// and a pipe, and the run took the windowed route.
#[test]
fn the_windowed_seq_routes_read_what_is_not_plain_through_the_model_7987() -> Result<()> {
    let middle = [
        seq_records(0, SIDE),
        b"\x1e} 5\n\x1e{\"a\":1\n\x1e\"a\x1eb\"\n\x1e\"\xff\"\n\x1e1 2\n".to_vec(),
        seq_records(SIDE, SIDE),
    ]
    .concat();
    let picked = seq_picked(&[0, 3000, 6000, 9000]);
    let rows: [(&str, Vec<u8>, String, &str); 4] = [
        (
            "bytes before the first RS",
            [&b"x\n"[..], &seq_records(0, 2 * SIDE)].concat(),
            picked.clone(),
            "",
        ),
        (
            "a mark that breaks off",
            [&b"\xef\xbb"[..], &seq_records(0, 2 * SIDE)].concat(),
            picked.clone(),
            "",
        ),
        (
            "faults in the middle",
            middle,
            format!(
                "{}\x1e5\n\x1e\"\u{fffd}\"\n\x1e1\n\x1e2\n{}",
                seq_picked(&[0, 3000]),
                seq_picked(&[6000, 9000])
            ),
            "jq: ignoring parse error: Unmatched '}' at line 6001, column 2 (need RS to resync)\n\
             jq: ignoring parse error: Truncated value at line 6003, column 4\n\
             jq: ignoring parse error: Invalid numeric literal at line 6003, column 6 (need RS to resync)\n",
        ),
        (
            "no RS at all",
            records(0, 2 * SIDE),
            String::new(),
            "jq: ignoring parse error: Unfinished abandoned text at EOF at line 12001, column 0\n",
        ),
    ];
    for (name, input, out, err) in rows {
        assert!(input.len() >= small_window::MIN_BYTES, "{name}");
        for stdin in [false, true] {
            let got = run_windowed(&input, &["--seq", "-c", SEQ_PICK], stdin, &[])?;
            assert_eq!(
                (got.0.as_str(), got.1.as_str(), got.2),
                (out.as_str(), err, 0),
                "{name}, stdin {stdin}"
            );
            assert_eq!(got.3, "seq\n", "{name}, stdin {stdin}: the windowed route");
            // The old gate, which hands the stream on at the first record it cannot carry on after,
            // gives the same answers (`SUCCINCTLY_READER_MODEL=0`, kept until step 10).
            let off = [("SUCCINCTLY_READER_MODEL", "0")];
            let old = run_windowed(&input, &["--seq", "-c", SEQ_PICK], stdin, &off)?;
            assert_eq!(
                (old.0, old.1, old.2),
                (got.0, got.1, got.2),
                "{name}, stdin {stdin}"
            );
        }
    }
    Ok(())
}

/// Step 8: a NUL outside a string in a `--seq` record is a fault at the NUL (ADR-0018's E2), on the
/// windowed route too, and the reader reads on in the same read, as both releases do after a fault
/// under `--seq`. This row is `succinctly jq`'s own answer: jq 1.7.1 and 1.8.2 read the NUL into the
/// token and say `Invalid numeric literal at line 6001, column 7`.
#[test]
fn a_nul_in_a_seq_record_is_a_fault_at_the_nul_on_the_windowed_route_7987() -> Result<()> {
    let input = [
        seq_records(0, SIDE),
        b"\x1e[1,\x002]\n".to_vec(),
        seq_records(SIDE, SIDE),
    ]
    .concat();
    for stdin in [false, true] {
        let got = run_windowed(&input, &["--seq", "-c", SEQ_PICK], stdin, &[])?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (
                seq_picked(&[0, 3000, 6000, 9000]).as_str(),
                "jq: ignoring parse error: Invalid character at line 6001, column 5 (need RS to resync)\n\
                 jq: ignoring parse error: Unmatched ']' at line 6001, column 7 (need RS to resync)\n",
                0
            ),
            "stdin {stdin}"
        );
        assert_eq!(got.3, "seq\n", "stdin {stdin}");
    }
    Ok(())
}

/// A file of a list: its name and its bytes.
type SeqFile = (&'static str, Vec<u8>);

/// Step 8: a `--seq` list reads every file that is not plain records through the model, the ones
/// that do not open with an RS among them (which the old gate handed on with every file after them),
/// carrying jq's parser across the seams. jq 1.7.1's answers (1.8.2 prints the same).
#[test]
fn a_seq_list_reads_its_files_through_the_model_7987() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("routes.log");
    let lists: [(&[SeqFile], String, &str); 2] = [
        (
            &[
                ("a.seq", seq_records(0, SIDE)),
                ("b.seq", [&b"garbage\n"[..], &seq_records(SIDE, SIDE)].concat()),
                ("c.seq", seq_records(2 * SIDE, 10)),
            ],
            seq_picked(&[0, 3000, 6000, 9000, 12000]),
            "jq: ignoring parse error: Invalid numeric literal at line 6002, column 0 (need RS to resync)\n",
        ),
        (
            &[
                ("a.seq", seq_records(0, SIDE)),
                (
                    "b.seq",
                    [
                        seq_records(SIDE, SIDE / 2),
                        b"\x1e\"x\n".to_vec(),
                        seq_records(SIDE + SIDE / 2, SIDE / 2),
                    ]
                    .concat(),
                ),
                ("c.seq", b"\n\x1e1\n".to_vec()),
            ],
            format!("{}\x1e1\n", seq_picked(&[0, 3000, 6000, 9000])),
            "jq: ignoring parse error: Truncated value at line 9002, column 1\n",
        ),
    ];
    for (files, out, err) in lists {
        let mut args = vec!["--seq", "-c", SEQ_PICK];
        for (name, bytes) in files {
            std::fs::write(dir.path().join(name), bytes)?;
            args.push(name);
        }
        let window = small_window::WINDOW.to_string();
        let log_path = log.to_string_lossy().into_owned();
        let mut env = vec![("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", log_path.as_str())];
        if cfg!(debug_assertions) {
            env.push((small_window::ENV, &window));
        }
        let _ = std::fs::remove_file(&log);
        let got = run(dir.path(), &args, b"", &env)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (out.as_str(), err, 0)
        );
        assert_eq!(std::fs::read_to_string(&log)?, "seq\n");
    }
    Ok(())
}

/// `-n` with the program that reads every input with its position, as the rows below capture it.
const TRACE4: &str = "[limit(4; repeat(try [input, input_line_number, input_filename] catch [., \
                      input_line_number, input_filename]))]";

/// #7987 step 9b: every `--stream` route reads through the reader model's streaming session. A
/// fault in the read that met the end of the input under `-n -s --stream` ends its call, and the
/// next call's read closes the input before the slurp loop returns its array, so the array is read
/// with no file named, as jq 1.7.1 names it (jq 1.8.2 names the file, which it keeps after a
/// close); the old reader named the file. Captured from jq 1.7.1, whose order these rows share.
#[test]
fn a_slurped_stream_is_returned_where_jq_1_7_1_returns_it_7987() -> Result<()> {
    let rows: &[(&[u8], &str)] = &[
        (
            b"[1]}",
            "[[\"Unmatched '}' at the top-level at line 1, column 4\",0,\"f.json\"],\
             [[[[0],1],[[0]]],0,null],[\"break\",0,null],[\"break\",0,null]]\n",
        ),
        (
            b"1 }",
            "[[\"Unmatched '}' at the top-level at line 1, column 3\",0,\"f.json\"],\
             [[[[],1]],0,null],[\"break\",0,null],[\"break\",0,null]]\n",
        ),
        (
            b"[1,2",
            "[[\"Unfinished JSON term at EOF at line 1, column 4\",0,\"f.json\"],\
             [[[[0],1]],0,null],[\"break\",0,null],[\"break\",0,null]]\n",
        ),
        (
            b"\"a\"\n}",
            "[[\"Unmatched '}' at the top-level at line 2, column 1\",1,\"f.json\"],\
             [[[[],\"a\"]],0,null],[\"break\",0,null],[\"break\",0,null]]\n",
        ),
        // The listed exception (`--stream --slurp keeps 1.8.2's order and its fault`, #7807): jq
        // 1.7.1 returns `[[[0],1]]` and then raises the fault, jq 1.8.2 raises the fault first and
        // names `f.json` for both. Each keeps the position jq 1.7.1 reads it at: the array where
        // jq 1.7.1's loop returned it, the fault after the read that closed the input.
        (
            b"[1,",
            "[[\"Unfinished JSON term at EOF at line 1, column 3\",0,null],\
             [[[[0],1]],0,\"f.json\"],[\"break\",0,null],[\"break\",0,null]]\n",
        ),
    ];
    for &(text, want) in rows {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("f.json"), text)?;
        let got = run(
            dir.path(),
            &["--stream", "-c", "-n", "-s", TRACE4, "f.json"],
            b"",
            &[],
        )?;
        assert_eq!(got, (want.to_string(), String::new(), 0), "{text:?}");
    }
    Ok(())
}

/// #7987 step 9b: under `--seq --stream` the call after the one that returned the last value reads
/// again and closes the input, so the end of input names no file, as jq 1.7.1 says and as
/// `--seq` without `--stream` says; the old reader named the file there once. Captured from jq
/// 1.7.1 (jq 1.8.2 names the file, which it keeps after a close).
#[test]
fn the_end_of_a_seq_stream_names_no_file_7987() -> Result<()> {
    for text in [&b"\x1e1 "[..], b"\x1e\"a\"", b"\x1e1\r"] {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("s.json"), text)?;
        let got = run(
            dir.path(),
            &["--seq", "--stream", "-c", "-n", TRACE4, "s.json"],
            b"",
            &[],
        )?;
        let value = if text.contains(&b'"') { "\"a\"" } else { "1" };
        let want = format!(
            "\x1e[[[[],{value}],0,\"s.json\"],[\"break\",0,null],[\"break\",0,null],[\"break\",0,null]]\n"
        );
        assert_eq!(got, (want, String::new(), 0), "{text:?}");
    }
    Ok(())
}

/// Step 10a: the `--seq` routes that read a stream whole (a file under 16 KiB, a short pipe, `-s`),
/// and the walk the `input` queue reads one through, read through the reader model in its `--seq`
/// mode. These rows moved from jq 1.8.2's answer to jq 1.7.1's (#7971): every expected output was
/// captured from `/usr/bin/jq` 1.7.1, and each row says what `/opt/homebrew/bin/jq` 1.8.2 prints.
static WHOLE_SEQ_ROWS: &[Row] = &[
    // A mark that breaks off keeps the number its last read leaves waiting, and its warning (jq
    // 1.8.2's empty last call wiped both: `1` alone).
    (
        &[],
        &["--seq", "-c", "."],
        b"\xef\xbb1 2",
        (
            "\u{1e}1\n",
            "jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 1, column 3\n",
            0,
        ),
    ),
    // `-s` returns the array before the end-of-input check of the value its last byte completed, so
    // the program runs first and the warning comes after it (jq 1.8.2: the warning first).
    (
        &[],
        &["--seq", "-s", "-c", "error(\"x\")"],
        b"\x1e1{",
        (
            "",
            "jq: error (at <stdin>:0): x\n\
             jq: ignoring parse error: Unfinished JSON term at EOF at line 1, column 3\n",
            5,
        ),
    ),
    // ... and the program's `input` after the array reads that warning (jq 1.8.2: `break`).
    (
        &[],
        &["--seq", "-s", "-c", "[., (try input catch .)]"],
        b"\x1e1{",
        (
            "\u{1e}[[1],\"Unfinished JSON term at EOF at line 1, column 3\"]\n",
            "",
            0,
        ),
    ),
    // ... and under `-n` the array comes before it (jq 1.8.2: the fault first).
    (
        &[],
        &[
            "--seq",
            "-n",
            "-s",
            "-c",
            "[limit(3; repeat(try [input, input_line_number] catch [., input_line_number]))]",
        ],
        b"\x1e1{",
        (
            "\u{1e}[[[1],0],[\"Unfinished JSON term at EOF at line 1, column 3\",0],[\"break\",0]]\n",
            "",
            0,
        ),
    ),
    // A fault in the read that met the end loses the array's position (both releases agree).
    (
        &[],
        &["--seq", "-s", "-c", "error(\"y\")"],
        b"\x1e[0,]",
        (
            "",
            "jq: ignoring parse error: Expected another array element at line 1, column 5 (need RS to resync)\n\
             jq: error (at <unknown>): y\n",
            5,
        ),
    ),
    // After the end of input the reader has closed the file (jq 1.8.2 keeps naming it).
    (
        &[("n.json", b"1 2\n")],
        &[
            "--seq",
            "-n",
            "-c",
            "[limit(4; repeat(try [input, input_line_number, input_filename] catch [., input_line_number, input_filename]))]",
        ],
        b"",
        (
            "\u{1e}[[\"Unfinished abandoned text at EOF at line 2, column 0\",1,\"n.json\"],\
             [\"break\",0,null],[\"break\",0,null],[\"break\",0,null]]\n",
            "",
            0,
        ),
    ),
];

#[test]
fn the_whole_seq_routes_read_through_the_reader_model_7987() -> Result<()> {
    for &(files, args, stdin, (out, err, code)) in WHOLE_SEQ_ROWS {
        let dir = tempfile::tempdir()?;
        for (name, bytes) in files {
            std::fs::write(dir.path().join(name), bytes)?;
        }
        let mut argv: Vec<&str> = args.to_vec();
        argv.extend(files.iter().map(|(name, _)| *name));
        let got = run(dir.path(), &argv, stdin, &[])?;
        assert_eq!(
            got,
            (out.to_string(), err.to_string(), code),
            "{argv:?} {stdin:?}"
        );
    }
    Ok(())
}

/// `SUCCINCTLY_READER_MODEL=0` keeps the old `--seq` reader on these routes until step 10b: the mark
/// row gives its jq 1.8.2 answer again.
#[test]
fn the_switch_selects_the_old_reader_on_the_whole_seq_routes_7987() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let got = run(
        dir.path(),
        &["--seq", "-c", "."],
        b"\xef\xbb1 2",
        &[("SUCCINCTLY_READER_MODEL", "0")],
    )?;
    assert_eq!(got, ("\u{1e}1\n".to_string(), String::new(), 0));
    Ok(())
}

/// A document nested past jq's depth limit, which opens in one file (`{` then 161 `[`), takes 95 more
/// `[` in the next and closes in a third: jq 1.7.1 refuses its 257th bracket, in the second file, and
/// reads the third from its front (1.8.2 agrees). The stitch took the fault for one in the first
/// file's bytes, as the depth was counted from the `[` in key position and not from the `{`, so it
/// moved the second file on to the third and read the first's bytes as a document cut off at the end
/// of input (`Unfinished JSON term at EOF at line 4, column 162`, then a 257-deep array). The faults
/// after the first are best effort (ADR-0018's E1), so the program names only the first.
#[test]
fn a_document_past_the_depth_limit_over_three_files_is_refused_where_jq_refuses_it_7987(
) -> Result<()> {
    let program = "[label $s | foreach range(1; 1e6) as $i (null; try input catch (if . == \
                   \"No more inputs\" or . == \"break\" then break $s elif startswith(\"Exceeds\") \
                   then . else \"a later fault\" end))] | [length, map(select(type != \"object\" or \
                   (has(\"id\") | not)))]";
    let first = [
        &b"{\"a\":\"\xc3\xa9\"} [1,\n2]\n\"\xe2\x82\xac\" 3\n{"[..],
        &[b'['; 161],
    ]
    .concat();
    let second = vec![b'['; 95];
    let third = [
        &b"[]"[..],
        &[b']'; 256],
        b"\n\"b\":\n[]} true\n\n\n7\n[\"x\"]\n",
    ]
    .concat();
    let tail = |line: usize| {
        format!(
            ",[{{\"a\":\"\u{e9}\"}},[1,2],\"\u{20ac}\",3,\"Exceeds depth limit for parsing at line \
             {line}, column 257\",[],\"a later fault\",\"b\",\"a later fault\",[],\"a later \
             fault\",7,[\"x\"]]]\n"
        )
    };
    // Files read whole, then the lazy route over several files (the records put the first file past
    // the four windows it takes in a debug build).
    for (pad, want, route) in [
        (0, format!("[13{}", tail(4)), ""),
        (
            SIDE,
            format!("[{}{}", 13 + 2 * SIDE, tail(SIDE + 4)),
            "inputs\n",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("a.json"),
            [records(0, pad), first.clone()].concat(),
        )?;
        std::fs::write(dir.path().join("b.json"), &second)?;
        std::fs::write(
            dir.path().join("c.json"),
            [third.clone(), records(pad, pad)].concat(),
        )?;
        let window = small_window::WINDOW.to_string();
        let log = dir.path().join("routes.log");
        let log_path = log.to_string_lossy().into_owned();
        let mut env = vec![("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", log_path.as_str())];
        if cfg!(debug_assertions) {
            env.push((small_window::ENV, &window));
        }
        let args = ["-c", "-n", program, "a.json", "b.json", "c.json"];
        let got = run(dir.path(), &args, b"", &env)?;
        assert_eq!(got, (want, String::new(), 0), "{pad} records a side");
        if cfg!(debug_assertions) {
            assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), route);
        }
    }
    // One bracket short of the limit, closed in the third file: jq refuses the `}` the `[` in key
    // position is closed by, and reads on to `3`. The stitch met the validator's own depth limit in
    // the first file's bytes, read on from the second file and handed out a 256-deep array.
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("a.json"),
        [&b"1\n{"[..], &[b'['; 161]].concat(),
    )?;
    std::fs::write(dir.path().join("b.json"), [b'['; 94])?;
    std::fs::write(
        dir.path().join("c.json"),
        [&[b']'; 255][..], b"}\n3\n"].concat(),
    )?;
    let got = run(
        dir.path(),
        &[
            "-c",
            "-n",
            "[range(3) | try input catch .]",
            "a.json",
            "b.json",
            "c.json",
        ],
        b"",
        &[],
    )?;
    let want = "[1,\"Objects must consist of key:value pairs at line 2, column 512\",3]\n";
    assert_eq!(got, (want.to_owned(), String::new(), 0));
    Ok(())
}
