//! #8214: a multi-file `--seq` list whose non-last file ends inside an open value (container,
//! string, or bare literal) hits `SeqModelStep::Decline` -> `WindowedFile::hand_on_seq_tail` and
//! hands the remainder of that file and every following file to the whole-stream route via
//! `hand_on_seq_files_tail`.
//!
//! Every expected output was captured from `/usr/bin/jq` 1.7.1.

#![cfg(unix)]

use anyhow::Result;

use crate::{small_window, spawn_with_signal_retry, succinctly_bin};

/// Records in the plain prefix: scaled with `small_window` so the files exceed
/// `small_window::MIN_BYTES` (4 windows) in both debug and release builds.
const PLAIN_RECORDS: usize = small_window::scaled(64_000);

fn plain_records(from: usize, count: usize) -> Vec<u8> {
    let pad = "x".repeat(60);
    (from..from + count)
        .flat_map(|i| format!("\x1e{{\"id\":{i},\"pad\":\"{pad}\"}}\n").into_bytes())
        .collect()
}

fn run_windowed_seq(
    dir: &std::path::Path,
    filter: &str,
    files: &[&str],
) -> Result<(String, String, i32, String)> {
    let log = dir.join("route.log");
    let _ = std::fs::remove_file(&log);
    let log_path = log.to_string_lossy().into_owned();
    let window = small_window::WINDOW.to_string();
    let (output, code) = spawn_with_signal_retry(
        || {
            let mut command = std::process::Command::new(succinctly_bin());
            command
                .arg("jq")
                .args(["--seq", "-c", filter])
                .args(files)
                .current_dir(dir)
                .env("LC_ALL", "C")
                .env("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", &log_path);
            if cfg!(debug_assertions) {
                command.env(small_window::ENV, &window);
            }
            command
        },
        None,
    )?;
    let route = std::fs::read_to_string(&log)?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        code,
        route,
    ))
}

/// A two-file `--seq` list whose first file has a plain run, a fault record (`RS }x LF`), and ends
/// inside an open value (`RS {"open":` with and without a trailing newline, an open string, and a
/// bare number) continued in the second file. Captured from `/usr/bin/jq` 1.7.1.
#[test]
fn multi_file_seq_declines_and_hands_on_open_value_across_seam_8214() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let prefix = plain_records(0, PLAIN_RECORDS);
    assert!(
        prefix.len() > small_window::MIN_BYTES,
        "fixture must enter windowed_seq_file"
    );
    let filter = r#"if type == "object" and has("id") then empty else . end"#;
    let w = PLAIN_RECORDS;

    struct Case {
        name: &'static str,
        suffix: &'static [u8],
        second: &'static [u8],
        want_out: &'static str,
        want_err: String,
    }
    let cases = [
        Case {
            name: "open_object_no_nl",
            suffix: b"\x1e}x\n\x1e{\"open\":",
            second: b"1}\n\x1e{\"after\":2}\n\x1e}\n",
            want_out: "\x1e{\"open\":1}\n\x1e{\"after\":2}\n",
            want_err: format!(
                "jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n\
                 jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n\
                 jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n",
                w + 1,
                w + 2,
                w + 4,
            ),
        },
        Case {
            name: "open_object_with_nl",
            suffix: b"\x1e}x\n\x1e{\"open\":\n",
            second: b"1}\n\x1e{\"after\":2}\n\x1e}\n",
            want_out: "\x1e{\"open\":1}\n\x1e{\"after\":2}\n",
            want_err: format!(
                "jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n\
                 jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n\
                 jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n",
                w + 1,
                w + 2,
                w + 5,
            ),
        },
        Case {
            name: "open_string",
            suffix: b"\x1e\"hello",
            second: b" world\"\n",
            want_out: "\x1e\"hello world\"\n",
            want_err: String::new(),
        },
        Case {
            name: "open_number",
            suffix: b"\x1e42",
            second: b"3\n",
            want_out: "\x1e423\n",
            want_err: String::new(),
        },
    ];

    for Case {
        name,
        suffix,
        second,
        want_out,
        want_err,
    } in &cases
    {
        std::fs::write(dir.path().join("a.seq"), [&prefix[..], suffix].concat())?;
        std::fs::write(dir.path().join("b.seq"), second)?;
        let (out, err, code, route) = run_windowed_seq(dir.path(), filter, &["a.seq", "b.seq"])?;
        assert_eq!(route, "seq\n", "{name}");
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want_out, want_err.as_str(), 0),
            "{name}"
        );
    }
    Ok(())
}

/// A three-file `--seq` list where the middle file declines at an open object across its seam into
/// the third file: parse warnings keep stream-wide line numbers while runtime errors keep per-file
/// line numbers (`(at c.seq:2)`). Captured from `/usr/bin/jq` 1.7.1.
#[test]
fn three_file_seq_decline_preserves_stream_and_file_lines_8214() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let half = PLAIN_RECORDS / 2;
    let first = plain_records(0, half);
    let second = [
        plain_records(half, PLAIN_RECORDS - half),
        b"\x1e}x\n\x1e{\"open\":".to_vec(),
    ]
    .concat();
    let third = b"1}\n\x1e{\"boom\":true}\n\x1e}\n";
    assert!(
        first.len() + second.len() > small_window::MIN_BYTES,
        "fixture must enter windowed_seq_file"
    );
    std::fs::write(dir.path().join("a.seq"), &first)?;
    std::fs::write(dir.path().join("b.seq"), &second)?;
    std::fs::write(dir.path().join("c.seq"), third)?;

    let filter =
        r#"if .boom then error("boom") elif .open then [input_filename, .open] else empty end"#;
    let (out, err, code, route) =
        run_windowed_seq(dir.path(), filter, &["a.seq", "b.seq", "c.seq"])?;
    let w = PLAIN_RECORDS;
    let want_err = format!(
        "jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n\
         jq: ignoring parse error: Invalid numeric literal at line {}, column 0 (need RS to resync)\n\
         jq: error (at c.seq:2): boom\n\
         jq: ignoring parse error: Unmatched '}}' at line {}, column 2 (need RS to resync)\n",
        w + 1,
        w + 2,
        w + 4,
    );
    assert_eq!(route, "seq\n");
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("\x1e[\"c.seq\",1]\n", want_err.as_str(), 5)
    );
    Ok(())
}
