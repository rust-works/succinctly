//! #8226: under `--seq -n`, a last record cut short is reported by the `input` that reads it.
//! jq 1.7.1 raises `break` one call earlier: the RS that opens its last read is an empty record
//! returned with nothing, and the read that reached the end of input then reads as the end of the
//! stream (#2998), so that call is "no more inputs" and the next one scans the rest of the read.
//! jq 1.8.2 reads every record (one refill later), and so does `succinctly jq`: the listed
//! exception of #7718, recorded on `docs/compliance/jq/limitations.md`. Keeping 1.7.1's `break` for
//! `input` alone would end `inputs` there and drop the records behind it, which #7718 removed.
//!
//! Every expectation was captured from jq 1.8.2 (`/opt/homebrew/bin/jq`); the comments give jq
//! 1.7.1's (`/usr/bin/jq`). Each is held on a file, the file read whole, standard input from the
//! file, a pipe and two files, and after a large stream.

#![cfg(unix)]

use anyhow::Result;

use super::i7991::{every_route, two_files, Answer};
use crate::small_window;

const TRY5: &str = "[limit(5; repeat(try input catch .))]";

fn owned(stdout: &str) -> Answer {
    (stdout.to_string(), String::new(), 0)
}

#[test]
fn a_last_record_cut_short_is_reported_by_the_input_that_reads_it_8226() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rows: [(&[u8], &[&str], &str); 5] = [
        // The issue's stream. jq 1.7.1: `[1,4,"break","Unfinished ... line 4, column 3","break"]`.
        (
            b"\x1e1\n\x1e{\n\x1e4\n\x1e[1",
            &["--seq", "-n", "-c", TRY5],
            "\x1e[1,4,\"Unfinished JSON term at EOF at line 4, column 3\",\"break\",\"break\"]\n",
        ),
        // Without the record that never completes: the same order. jq 1.7.1:
        // `[1,4,"break","Unfinished ... line 3, column 3","break"]`.
        (
            b"\x1e1\n\x1e4\n\x1e[1",
            &["--seq", "-n", "-c", TRY5],
            "\x1e[1,4,\"Unfinished JSON term at EOF at line 3, column 3\",\"break\",\"break\"]\n",
        ),
        // jq 1.7.1: `[1,"break","Unfinished ... line 2, column 3","break","break"]`.
        (
            b"\x1e1\n\x1e[1",
            &["--seq", "-n", "-c", TRY5],
            "\x1e[1,\"Unfinished JSON term at EOF at line 2, column 3\",\"break\",\"break\",\"break\"]\n",
        ),
        // The record alone: no `break` comes first in either release.
        (
            b"\x1e[1",
            &["--seq", "-n", "-c", TRY5],
            "\x1e[\"Unfinished JSON term at EOF at line 1, column 3\",\"break\",\"break\",\"break\",\"break\"]\n",
        ),
        // `inputs` meets the fault where jq 1.7.1 ended at the `break` and printed `[1,4]`.
        (
            b"\x1e1\n\x1e4\n\x1e[1",
            &["--seq", "-n", "-c", "try [inputs] catch ."],
            "\x1e\"Unfinished JSON term at EOF at line 3, column 3\"\n",
        ),
    ];
    for (bytes, args, stdout) in rows {
        let want = owned(stdout);
        every_route("i8226", dir.path(), args, bytes, &want)?;
        // The last record in a file of its own.
        let at = bytes.iter().rposition(|&b| b == 0x1e).expect("an RS");
        if at > 0 {
            let split = two_files("i8226", dir.path(), args, bytes, at)?;
            assert_eq!(split, want, "{args:?} over two files of {bytes:?}");
        }
    }
    Ok(())
}

/// The issue's tail after enough records for the windowed `--seq` routes: the line moves.
#[test]
fn a_last_record_cut_short_after_a_large_stream_8226() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let records = small_window::MIN_BYTES / 3 + 1;
    let mut bytes = b"\x1e0\n".repeat(records);
    bytes.extend_from_slice(b"\x1e1\n\x1e4\n\x1e[1");
    let program = format!(
        "[limit({}; repeat(try input catch .))] | .[{records}:]",
        records + 5
    );
    let want = owned(&format!(
        "\x1e[1,4,\"Unfinished JSON term at EOF at line {}, column 3\",\"break\",\"break\"]\n",
        records + 3
    ));
    let in_windows = every_route(
        "i8226",
        dir.path(),
        &["--seq", "-n", "-c", &program],
        &bytes,
        &want,
    )?;
    assert!(in_windows, "the file and the pipe are read in windows");
    Ok(())
}
