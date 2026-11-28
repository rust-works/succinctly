//! #8114: `--seq --stream` and `--seq --stream-errors` read the stream one read at a time, through
//! the reader model's streaming session in its `--seq` mode, as plain `--stream` does since #7987's
//! step 9b, instead of reading it whole and holding every event before the program runs.
//!
//! Every expected output was captured from jq 1.7.1 (`/usr/bin/jq`); jq 1.8.2
//! (`/opt/homebrew/bin/jq`) prints the same on every row.

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

/// `succinctly jq ARGS` in `dir` with standard input `stdin` and `env` set: (stdout, stderr,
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

const FAULTS: &[u8] = b"\x1e[1,{\"a\":2}]\n\x1e}x\n\x1e\"b\"\n";
const FAULT_WARNINGS: &str = "jq: ignoring parse error: Unmatched '}' at the top-level at line 2, column 2 (need RS to resync)\n\
     jq: ignoring parse error: Invalid numeric literal at line 3, column 0 (need RS to resync)\n";

static ROWS: &[Row] = &[
    // The main loop warns of each fault and reads on.
    (
        &[],
        &["--seq", "--stream", "-c", "."],
        FAULTS,
        (
            "[[0],1]\n[[1,\"a\"],2]\n[[1,\"a\"]]\n[[1]]\n[[],\"b\"]\n",
            FAULT_WARNINGS,
            0,
        ),
    ),
    // Each with the place jq's reader stood at.
    (
        &[("s.json", FAULTS)],
        &["--seq", "--stream", "-c", "[., input_line_number, input_filename]"],
        b"",
        (
            "[[[0],1],1,\"s.json\"]\n[[[1,\"a\"],2],1,\"s.json\"]\n[[[1,\"a\"]],1,\"s.json\"]\n\
             [[[1]],1,\"s.json\"]\n[[[],\"b\"],3,\"s.json\"]\n",
            FAULT_WARNINGS,
            0,
        ),
    ),
    // Under `--stream-errors` each fault is an event.
    (
        &[],
        &["--seq", "--stream-errors", "-c", "."],
        FAULTS,
        (
            "[[0],1]\n[[1,\"a\"],2]\n[[1,\"a\"]]\n[[1]]\n\
             [\"Unmatched '}' at the top-level at line 2, column 2 (need RS to resync)\",[]]\n\
             [\"Invalid numeric literal at line 3, column 0 (need RS to resync)\",[]]\n[[],\"b\"]\n",
            "",
            0,
        ),
    ),
    // Under `-n` the program's `input` raises each fault.
    (
        &[],
        &[
            "--seq",
            "--stream",
            "-c",
            "-n",
            "[limit(5; repeat(try [input, input_line_number] catch [., input_line_number]))]",
        ],
        b"\x1e[1]\n\x1e{\"a\"\n\x1e2\n",
        (
            "[[[[0],1],1],[[[0]],1],[\"Truncated value at line 3, column 1\",3],[[[],2],3],[\"break\",3]]\n",
            "",
            0,
        ),
    ),
    // A record cut across files is read as one, as jq's reader reads the files as one stream.
    (
        &[
            ("t1.json", b"\x1e{\"a\":[1,\n"),
            ("t2.json", b"2]}\n\x1e\"c\"\n"),
        ],
        &["--seq", "--stream", "-c", "."],
        b"",
        (
            "[[\"a\",0],1]\n[[\"a\",1],2]\n[[\"a\",1]]\n[[\"a\"]]\n[[],\"c\"]\n",
            "",
            0,
        ),
    ),
    (
        &[
            ("t1.json", b"\x1e{\"a\":[1,\n"),
            ("t2.json", b"2]}\n\x1e\"c\"\n"),
        ],
        &["--seq", "--stream-errors", "-c", "-n", "[inputs]"],
        b"",
        (
            "[[[\"a\",0],1],[[\"a\",1],2],[[\"a\",1]],[[\"a\"]],[[],\"c\"]]\n",
            "",
            0,
        ),
    ),
    // A program that stops early reads no further.
    (
        &[("s.json", FAULTS)],
        &["--seq", "--stream", "-c", "-n", "first(inputs)"],
        b"",
        ("[[0],1]\n", "", 0),
    ),
];

/// Writes each row's files in a directory of its own.
fn row_dir(files: &[(&str, &[u8])]) -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    for (name, bytes) in files {
        std::fs::write(dir.path().join(name), bytes)?;
    }
    Ok(dir)
}

/// The rows, on the reader that reads one read at a time, which the route log names.
#[test]
fn seq_stream_reads_one_read_at_a_time_8114() -> Result<()> {
    for (files, args, stdin, (out, err, code)) in ROWS {
        let dir = row_dir(files)?;
        let log = dir.path().join("route.log");
        let log_path = log.to_str().expect("a UTF-8 path").to_string();
        let mut argv: Vec<&str> = args.to_vec();
        argv.extend(files.iter().map(|(name, _)| *name));
        let got = run(
            dir.path(),
            &argv,
            stdin,
            &[("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", &log_path)],
        )?;
        assert_eq!(
            got,
            (out.to_string(), err.to_string(), *code),
            "{argv:?} {stdin:?}"
        );
        let routes = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            routes.lines().any(|route| route == "seq-stream"),
            "{argv:?}: {routes:?}"
        );
    }
    Ok(())
}

/// `SUCCINCTLY_READER_MODEL=0` keeps the whole read until step 10 of #7987 removes the switch: the
/// same answers, off the route.
#[test]
fn the_switch_keeps_the_whole_read_of_seq_stream_8114() -> Result<()> {
    for (files, args, stdin, (out, err, code)) in ROWS {
        let dir = row_dir(files)?;
        let log = dir.path().join("route.log");
        let log_path = log.to_str().expect("a UTF-8 path").to_string();
        let mut argv: Vec<&str> = args.to_vec();
        argv.extend(files.iter().map(|(name, _)| *name));
        let got = run(
            dir.path(),
            &argv,
            stdin,
            &[
                ("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", &log_path),
                ("SUCCINCTLY_READER_MODEL", "0"),
            ],
        )?;
        assert_eq!(
            got,
            (out.to_string(), err.to_string(), *code),
            "{argv:?} {stdin:?}"
        );
        let routes = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            !routes.lines().any(|route| route == "seq-stream"),
            "{argv:?}: {routes:?}"
        );
    }
    Ok(())
}
