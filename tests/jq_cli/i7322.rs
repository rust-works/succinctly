//! #7322: `succinctly jq --seq` over one regular file of 4 MiB or more, or a pipe, goes on reading a
//! window at a time after a record that is not `RS value LF` when plain records follow it: the stretch
//! is read as jq's `--seq` reader reads it, its values run and its warnings are printed where that
//! reader met them, and the rest of the stream is not held. Every row is checked against the same
//! bytes read whole (behind a named pipe, which the windowed routes decline, or on a pipe named `-`),
//! and pinned to jq 1.7.1's own output.
//!
//! In a debug build the files are a sixteenth of the size and the binary's window is 64 KiB
//! (`small_window`, #7376); a release build runs the same rows over the shipped window.

#![cfg(unix)]

use std::io::Write;
use std::process::Command;

use anyhow::Result;

use crate::fifo_feed::{self, Feed};
use crate::small_window::{self, scaled};

type Run = (String, String, i32);

/// How many records the fixtures have: about 6.5 MiB on the 1 MiB window, scaled with
/// `small_window` so every build stays well over four windows.
const RECORDS: usize = scaled(60_000);

/// A record cut short by the RS of the next one (the benchmark's `json-seq-bad-first` shape).
const CUT: &str = "\x1e{\"id\":-1,\"name\":\"cut\n";

/// Records jq's reader reads values from and warns of: a value after a fault, two values in one
/// record, a fault alone, a plain record between them, a bare `n` (worded by the `u` the string
/// before it left in jq's token buffer), and a number cut short by the next record's RS, which takes
/// that record with it as far as the windows go.
const MIXED: &str = "\x1e} 5\n\x1e1 2\n\x1e[1,]\n\x1e\"bu\"\n\x1en\n\x1e7";

/// A record jq reads a value from that is no RFC 8259 document, and a bare `n` behind it. The windows
/// did not carry on after it until #7341, so the rows below once checked the route that walks the rest
/// whole here; they check that `nan` is read where it is now, as jq reads it.
const NOT_JSON: &str = "\x1enan\n\x1en\n";

/// Prints the values that are not one of the fixture's records.
const ODD: &[&str] = &[
    "--seq",
    "-c",
    "if type==\"object\" and has(\"id\") then empty else . end",
];

/// Raises an error at each number, so the line jq names for it is on stderr among the warnings.
const NUMBERS: &[&str] = &[
    "--seq",
    "if type==\"number\" then error(\"n\") else empty end",
];

fn record(i: usize) -> String {
    format!(
        "\x1e{{\"id\":{i},\"name\":\"user {i}\",\"email\":\"user{i}@example.com\",\"tags\":[\"a\",\"b\",\"c\"],\"score\":{}}}\n",
        i % 1000
    )
}

fn records(range: std::ops::Range<usize>) -> String {
    range.map(record).collect()
}

fn shown(output: &std::process::Output, operand: Option<&std::path::Path>) -> Run {
    let name = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes).into_owned();
        match operand {
            Some(operand) => text.replace(&operand.display().to_string(), "<file>"),
            None => text,
        }
    };
    (
        name(&output.stdout),
        name(&output.stderr),
        output.status.code().unwrap_or(-1),
    )
}

/// `succinctly jq ARGS OPERAND` with stdin null, fed by `feeds` and held to their deadline (#7304).
fn jq(args: &[&str], operand: &std::path::Path, feeds: &[Feed]) -> Result<Run> {
    let output = fifo_feed::output(
        small_window::apply(
            Command::new(env!("CARGO_BIN_EXE_succinctly"))
                .arg("jq")
                .args(args)
                .arg(operand)
                .env("LC_ALL", "C"),
        ),
        feeds,
    )?;
    Ok(shown(&output, Some(operand)))
}

/// `succinctly jq ARGS FILE` over `bytes` in a named file (the windowed route) and behind a named pipe
/// (the route that reads it whole): the run, once the two are checked to be one.
fn named(args: &[&str], bytes: &[u8]) -> Result<Run> {
    assert!(
        bytes.len() > small_window::MIN_BYTES,
        "the file must be windowed"
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("f.seq");
    std::fs::File::create(&path)?.write_all(bytes)?;
    let fifo = dir.path().join("p");
    let feed = Feed::new(fifo.clone(), bytes.to_vec());
    let windowed = jq(args, &path, &[])?;
    let whole = jq(args, &fifo, std::slice::from_ref(&feed))?;
    assert_eq!(windowed, whole, "{args:?}");
    Ok(windowed)
}

/// `succinctly jq ARGS` over `bytes` on a pipe on standard input (windowed, #7164) and on a pipe named
/// `-` (the route that reads it whole).
fn piped(args: &[&str], bytes: &[u8]) -> Result<Run> {
    let run = |dash: bool| -> Result<Run> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
        command.arg("jq").args(args).env("LC_ALL", "C");
        small_window::apply(&mut command);
        if dash {
            command.arg("-");
        }
        Ok(shown(&fifo_feed::output_stdin(&mut command, bytes)?, None))
    };
    let windowed = run(false)?;
    assert_eq!(windowed, run(true)?, "{args:?}");
    Ok(windowed)
}

/// The benchmark's shape: the first record is cut short, and every record after it is plain. jq 1.7.1
/// warns once, at the RS that cuts it, and reads every record.
#[test]
fn a_seq_stream_whose_first_record_is_cut_reads_every_record_7322() -> Result<()> {
    let stream = format!("{CUT}{}", records(0..RECORDS)).into_bytes();
    let warning = "jq: ignoring parse error: Truncated value at line 2, column 1\n";
    let last = format!("\x1e{}\n", RECORDS - 1);
    for run in [named, piped] {
        let (out, err, status) = run(&["--seq", "-c", ".id?"], &stream)?;
        assert_eq!((err.as_str(), status), (warning, 0));
        assert_eq!(out.lines().count(), RECORDS);
        assert!(out.starts_with("\x1e0\n") && out.ends_with(&last));
        let (out, err, status) = run(ODD, &stream)?;
        assert_eq!((out.as_str(), err.as_str(), status), ("", warning, 0));
    }
    Ok(())
}

/// Stretches in the middle of the stream, twice: the values jq's reader finds in them are run, each
/// on the line jq names for it, and its warnings come between them where the reader met them. The
/// bare `n` is "Invalid numeric literal" (jq 1.7.1 said "Invalid literal" for the `u` of the plain
/// `"bu"` before it, #7525), and the number cut short by an RS is a warning.
#[test]
fn a_seq_stream_carries_on_after_stretches_in_its_middle_7322() -> Result<()> {
    let a = RECORDS / 3;
    let b = 2 * RECORDS / 3;
    let stream = format!(
        "{}{CUT}{}{MIXED}{}",
        records(0..a),
        records(a..b),
        records(b..RECORDS)
    )
    .into_bytes();
    let warnings = [
        format!(
            "jq: ignoring parse error: Truncated value at line {}, column 1\n",
            a + 2
        ),
        format!(
            "jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n",
            b + 2
        ),
        format!(
            "jq: ignoring parse error: Expected another array element at line {}, column 5 (need RS to resync)\n",
            b + 4
        ),
        format!(
            "jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n",
            b + 7
        ),
        format!(
            "jq: ignoring parse error: Potentially truncated top-level numeric value at line {}, column 3\n",
            b + 7
        ),
    ];
    for (run, name) in [(named as fn(_, _) -> _, "<file>"), (piped, "<stdin>")] {
        let (out, err, status) = run(ODD, &stream)?;
        assert_eq!(out, "\x1e5\n\x1e1\n\x1e2\n\x1e\"bu\"\n");
        assert_eq!((err, status), (warnings.concat(), 0));
        let (out, err, status) = run(NUMBERS, &stream)?;
        let errors = format!(
            "jq: error (at {name}:{}): n\njq: error (at {name}:{}): n\njq: error (at {name}:{}): n\n",
            b + 2,
            b + 3,
            b + 3
        );
        assert_eq!(
            (out.as_str(), err, status),
            (
                "",
                [
                    warnings[0].as_str(),
                    warnings[1].as_str(),
                    errors.as_str(),
                    warnings[2].as_str(),
                    warnings[3].as_str(),
                    warnings[4].as_str(),
                ]
                .concat(),
                0
            )
        );
        // The number's RS opens a plain record, which the stretch takes with it and still reads.
        let (out, _, _) = run(&["--seq", "-c", ".id?"], &stream)?;
        assert_eq!(out.lines().count(), RECORDS);
    }
    Ok(())
}

/// Stretches the windows carry on after, a `nan` among them (no RFC 8259 document, which until #7341
/// handed the rest of the stream on): the lines count every stretch before, and the bare `n` is worded
/// by the last token ("Invalid numeric literal" after `nan`). jq 1.7.1's output.
#[test]
fn a_seq_stream_is_handed_on_after_stretches_it_carried_on_past_7322() -> Result<()> {
    let a = RECORDS / 2;
    let b = RECORDS * 3 / 4;
    let stream = format!(
        "{CUT}{}{MIXED}{}{NOT_JSON}{}",
        records(0..a),
        records(a..b),
        records(b..RECORDS)
    )
    .into_bytes();
    let expected_err = format!(
        "jq: ignoring parse error: Truncated value at line 2, column 1\n\
         jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n\
         jq: ignoring parse error: Expected another array element at line {}, column 5 (need RS to resync)\n\
         jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n\
         jq: ignoring parse error: Potentially truncated top-level numeric value at line {}, column 3\n\
         jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n",
        a + 2,
        a + 4,
        a + 7,
        a + 7,
        b + 9
    );
    for (run, name) in [(named as fn(_, _) -> _, "<file>"), (piped, "<stdin>")] {
        let (out, err, status) = run(ODD, &stream)?;
        assert_eq!(out, "\x1e5\n\x1e1\n\x1e2\n\x1e\"bu\"\n\x1enull\n");
        assert_eq!((err.as_str(), status), (expected_err.as_str(), 0));
        let (_, err, status) = run(NUMBERS, &stream)?;
        assert_eq!(status, 0);
        assert!(
            err.ends_with(&format!(
                "jq: error (at {name}:{}): n\n\
                 jq: ignoring parse error: Expected another array element at line {}, column 5 (need RS to resync)\n\
                 jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n\
                 jq: ignoring parse error: Potentially truncated top-level numeric value at line {}, column 3\n\
                 jq: error (at {name}:{}): n\n\
                 jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n",
                a + 3,
                a + 4,
                a + 7,
                a + 7,
                b + 7,
                b + 9
            )),
            "{err}"
        );
    }
    Ok(())
}

/// A run that stops at a value in a stretch prints nothing the reader met after it: `halt_error` at
/// the stretch's first value leaves the warnings after it unsaid, as in jq 1.7.1.
#[test]
fn a_run_that_halts_in_a_stretch_prints_no_later_warning_7322() -> Result<()> {
    let mid = RECORDS / 2;
    let stream = format!("{}{MIXED}{}", records(0..mid), records(mid..RECORDS)).into_bytes();
    let (out, err, status) = named(
        &[
            "--seq",
            "if . == 5 then \"stop\\n\" | halt_error else empty end",
        ],
        &stream,
    )?;
    assert_eq!(
        (out.as_str(), err.as_str(), status),
        (
            "",
            format!(
                "jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\nstop\n",
                mid + 1
            )
            .as_str(),
            5
        )
    );
    Ok(())
}
