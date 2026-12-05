//! #7989: under `--seq`, a NUL inside a string. As outside `--seq` (#7991), the reader does not cut
//! a newline-less read at its NUL (E2, #7966), so a string reads on through it: an unfinished one
//! counts the NUL as a column, and a closed one is the control-character fault at its closing
//! quote. That is jq 1.7.1's answer over the same bytes with the NUL made `\u0001`, but where jq
//! 1.7.1 ends the stream at an RS that is the first thing its last read scans (#2998), which the
//! listed exception reads past (#7718); together they are jq 1.8.2's answer on every row here.
//!
//! Every expectation was captured from jq 1.8.2 (`/opt/homebrew/bin/jq`); the comments give jq
//! 1.7.1's (`/usr/bin/jq`). The `-s` rows are also jq 1.7.1's over the twin: its slurp reads on
//! past the RS. The cases are #7989's minimal repro and its seed-1 oracle cases (654, 806, 1395,
//! 1646), on a file, the file read whole, standard input from the file and a pipe, two files, and
//! after enough records for the windowed routes.

#![cfg(unix)]

use anyhow::Result;

use super::i7991::{every_route, two_files, Answer};
use crate::small_window;

const CONTROL: &str =
    "Invalid string: control characters from U+0000 through U+001F must be escaped";
const TRY6: &str = "[limit(6; repeat(try input catch .))]";

fn owned(stdout: &str, stderr: &str, status: i32) -> Answer {
    (stdout.to_string(), stderr.to_string(), status)
}

/// `--seq -c .`, `--seq -n` with six `try input`, and `--seq -s -c .` over `bytes`: `values` are
/// the records before the faults, `faults` the warnings in order.
fn three_rows(values: &[&str], faults: &[&str]) -> [(Vec<&'static str>, Answer); 3] {
    let plain: String = values.iter().map(|v| format!("\x1e{v}\n")).collect();
    let warnings: String = faults
        .iter()
        .map(|f| format!("jq: ignoring parse error: {f}\n"))
        .collect();
    let mut items: Vec<String> = values.iter().copied().map(str::to_owned).collect();
    items.extend(faults.iter().map(|f| format!("\"{f}\"")));
    while items.len() < 6 {
        items.push("\"break\"".into());
    }
    [
        (vec!["--seq", "-c", "."], owned(&plain, &warnings, 0)),
        (
            vec!["--seq", "-n", "-c", TRY6],
            owned(&format!("\x1e[{}]\n", items.join(",")), "", 0),
        ),
        (
            vec!["--seq", "-s", "-c", "."],
            owned(&format!("\x1e[{}]\n", values.join(",")), &warnings, 0),
        ),
    ]
}

#[test]
fn a_nul_in_a_string_under_seq_is_a_column_of_its_string_7989() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cases: [(&[u8], &[&str], &[&str]); 4] = [
        // The minimal repro. jq 1.7.1: nothing at all (#2998), and under `-n` `break` and then
        // the warning at column 3, where its cut ends the string.
        (
            b"\x1e\x1e\"\x00",
            &[],
            &["Unfinished string at EOF at line 1, column 4"],
        ),
        // Case 1395. jq 1.7.1: `0` alone; under `-n`, `break` and `Unfinished string at EOF at
        // line 2, column 3`.
        (
            b"\x1e0\n\x1e\"a\x00b\"",
            &["0"],
            &[&format!(
                "{CONTROL} at line 2, column 6 (need RS to resync)"
            )],
        ),
        // Case 1646. jq 1.7.1: `0` alone; under `-n`, `break` and `Unfinished string at EOF at
        // line 2, column 2`.
        (
            b"\x1e0\n\x1e\"\x00\"2",
            &["0"],
            &[
                &format!("{CONTROL} at line 2, column 4 (need RS to resync)"),
                "Potentially truncated top-level numeric value at EOF at line 2, column 5",
            ],
        ),
        // The minimal repro after a record. jq 1.7.1: `0` alone.
        (
            b"\x1e0\n\x1e\x1e\"\x00",
            &["0"],
            &["Unfinished string at EOF at line 2, column 4"],
        ),
    ];
    for (bytes, values, faults) in cases {
        for (args, want) in three_rows(values, faults) {
            every_route("i7989", dir.path(), &args, bytes, &want)?;
            // Two files, the first holding the first record: the answer is the stream's.
            if let Some(at) = bytes.iter().position(|&b| b == b'\n') {
                let split = two_files("i7989", dir.path(), &args, bytes, at + 1)?;
                assert_eq!(split, want, "{args:?} over two files of {bytes:?}");
            }
        }
    }
    Ok(())
}

/// Seed-1 cases 654 and 806, whose NUL sits by jq 1.7.1's 4,095-byte read edge: a record that opens
/// an array of 2,040 zeros, then a record with an unfinished string holding a NUL; and 1,364
/// records then a string holding a NUL and a number, over standard input.
#[test]
fn a_nul_in_a_string_at_the_read_edge_under_seq_7989() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // jq 1.7.1: `0` alone; `-s` warns at column 4086, where the cut ends the string.
    let mut c654 = b"\x1e0\n[".to_vec();
    c654.extend_from_slice(&b"0,".repeat(2040));
    c654.extend_from_slice(b" \x1e\"ab\x00,1]");
    for (args, want) in three_rows(&["0"], &["Unfinished string at EOF at line 2, column 4090"]) {
        every_route("i7989", dir.path(), &args, &c654, &want)?;
    }
    // jq 1.7.1: the 1,364 zeros alone; `-s` warns `Unfinished string at EOF at line 1365,
    // column 4`.
    let mut c806 = b"\x1e0\n".repeat(1364);
    c806.extend_from_slice(b"  \x1e\"\x00\"2");
    let warnings = format!(
        "jq: ignoring parse error: {CONTROL} at line 1365, column 6 (need RS to resync)\n\
         jq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 1365, column 7\n"
    );
    let zeros = "\x1e0\n".repeat(1364);
    every_route(
        "i7989",
        dir.path(),
        &["--seq", "-c", "."],
        &c806,
        &owned(&zeros, &warnings, 0),
    )?;
    let slurped = format!("\x1e[{}]\n", vec!["0"; 1364].join(","));
    every_route(
        "i7989",
        dir.path(),
        &["--seq", "-s", "-c", "."],
        &c806,
        &owned(&slurped, &warnings, 0),
    )?;
    Ok(())
}

/// The minimal repro after enough records for the windowed `--seq` routes: the line moves.
#[test]
fn a_nul_in_a_string_after_a_large_seq_stream_7989() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let records = small_window::MIN_BYTES / 3 + 1;
    let mut bytes = b"\x1e0\n".repeat(records);
    bytes.extend_from_slice(b"\x1e\x1e\"\x00");
    let want = owned(
        "",
        &format!(
            "jq: ignoring parse error: Unfinished string at EOF at line {}, column 4\n",
            records + 1
        ),
        0,
    );
    let in_windows = every_route(
        "i7989",
        dir.path(),
        &["--seq", "-c", "select(. != 0)"],
        &bytes,
        &want,
    )?;
    assert!(in_windows, "the file and the pipe are read in windows");
    Ok(())
}
