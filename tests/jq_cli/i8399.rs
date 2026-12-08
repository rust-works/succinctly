//! #8399: `-n -s` over a text with many parse faults ending in a cut UTF-8 sequence took time
//! quadratic in the number of faults: `read_json_tail` skipped `fault_cut` whenever the source was
//! lossy (any invalid UTF-8 byte in the file), so every resumed read past the first fault scanned
//! to EOF again.
//!
//! Every expected output below was captured from jq 1.7.1 (`/usr/bin/jq`).

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::{run_jq_binary_stdin, run_jq_over_byte_files};

const LIMIT_2: &str = "[limit(2; repeat(try input catch .))]";
const LIMIT_6: &str = "[limit(6; repeat(try input catch .))]";

#[test]
fn null_slurp_over_faults_and_cut_utf8_matches_jq_8399() -> Result<()> {
    let repro = [b"\x1e0\n".repeat(5), b"\xe2\x82".to_vec()].concat();
    let (out, err, code, _) = run_jq_over_byte_files(&["-c", "-n", "-s", LIMIT_2], &[&repro])?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (
            "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\"]\n",
            "",
            0,
        ),
        "repro file"
    );

    let (stdin_out, stdin_code) = run_jq_binary_stdin(LIMIT_2, &repro, &["-c", "-n", "-s"])?;
    assert_eq!(
        (String::from_utf8(stdin_out)?, stdin_code),
        (out, 0),
        "repro stdin"
    );

    struct Case<'a> {
        name: &'a str,
        args: &'a [&'a str],
        files: Vec<Vec<u8>>,
        expected_out: &'a str,
    }

    let three_cut = [b"\x1e0\n".repeat(3), b"\xe2\x82".to_vec()].concat();
    let cases = [
        Case {
            name: "cut_utf8_all",
            args: &["-c", "-n", "-s", LIMIT_6],
            files: vec![three_cut.clone()],
            expected_out: "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\",\"Invalid numeric literal at line 4, column 0\",\"Invalid numeric literal at EOF at line 4, column 2\",[],\"break\"]\n",
        },
        Case {
            name: "cut_in_unclosed_string",
            args: &["-c", "-n", "-s", LIMIT_6],
            files: vec![[b"\x1e0\n".repeat(3), b"\"abc\xe2\x82".to_vec()].concat()],
            expected_out: "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\",\"Invalid numeric literal at line 4, column 0\",\"Unfinished string at EOF at line 4, column 6\",[],\"break\"]\n",
        },
        Case {
            name: "cut_in_closed_string",
            args: &["-c", "-n", "-s", LIMIT_6],
            files: vec![[b"\x1e0\n".repeat(3), b"\"abc\xe2\x82\"".to_vec()].concat()],
            expected_out: "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\",\"Invalid numeric literal at line 4, column 0\",[\"abc\u{fffd}\"],\"break\",\"break\"]\n",
        },
        Case {
            name: "mid_file_invalid_utf8",
            args: &["-c", "-n", "-s", LIMIT_6],
            files: vec![[b"\xe2\x82\n".repeat(3), b"1\n".to_vec()].concat()],
            expected_out: "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\",\"Invalid numeric literal at line 4, column 0\",[1],\"break\",\"break\"]\n",
        },
        Case {
            name: "two_files",
            args: &["-c", "-n", "-s", "[limit(7; repeat(try input catch .))]"],
            files: vec![
                b"\x1e0\n".repeat(2),
                [b"\x1e0\n".repeat(2), b"\xe2\x82".to_vec()].concat(),
            ],
            expected_out: "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\",\"Invalid numeric literal at line 4, column 0\",\"Invalid numeric literal at line 5, column 0\",\"Invalid numeric literal at EOF at line 5, column 2\",[],\"break\"]\n",
        },
        Case {
            name: "seq_slurp",
            args: &["-c", "-n", "-s", "--seq", LIMIT_6],
            files: vec![three_cut.clone()],
            expected_out: "\x1e[\"Invalid numeric literal at EOF at line 4, column 2\",[0,0,0],\"break\",\"break\",\"break\",\"break\"]\n",
        },
        Case {
            name: "raw_slurp",
            args: &["-c", "-n", "-s", "-R", "[limit(3; repeat(try input catch .))]"],
            files: vec![three_cut.clone()],
            expected_out: "[\"\\u001e0\\n\\u001e0\\n\\u001e0\\n\u{fffd}\",\"break\",\"break\"]\n",
        },
    ];

    for case in &cases {
        let slices: Vec<&[u8]> = case.files.iter().map(Vec::as_slice).collect();
        let (got_out, got_err, got_code, _) = run_jq_over_byte_files(case.args, &slices)?;
        assert_eq!(
            (got_out.as_str(), got_err.as_str(), got_code),
            (case.expected_out, "", 0),
            "{}",
            case.name
        );
    }

    let (uncaught_out, uncaught_err, uncaught_code, paths) =
        run_jq_over_byte_files(&["-c", "-n", "-s", "input"], &[&three_cut])?;
    assert_eq!(uncaught_out, "");
    assert_eq!(uncaught_code, 5);
    assert_eq!(
        uncaught_err,
        format!(
            "jq: error (at {}:1): Invalid numeric literal at line 2, column 0\n",
            paths[0]
        )
    );
    Ok(())
}

/// 32,000 faulty lines ending in a cut UTF-8 sequence: `read_json_tail` cuts each resumed read at
/// the next fault, so `-n -s` completes linearly in a fraction of a second even in a debug build.
#[test]
fn null_slurp_over_many_faults_and_cut_utf8_is_linear_8399() -> Result<()> {
    let mut input = Vec::with_capacity(32_000 * 3 + 2);
    for _ in 0..32_000 {
        input.extend_from_slice(b"\x1e0\n");
    }
    input.extend_from_slice(b"\xe2\x82");

    let started = Instant::now();
    let (out, err, code, _) = run_jq_over_byte_files(&["-c", "-n", "-s", LIMIT_2], &[&input])?;
    let elapsed = started.elapsed();

    assert_eq!(code, 0, "stderr: {err}");
    assert_eq!(err, "");
    assert_eq!(
        out,
        "[\"Invalid numeric literal at line 2, column 0\",\"Invalid numeric literal at line 3, column 0\"]\n"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "expected linear time (< 10s), took {elapsed:?}"
    );
    Ok(())
}
