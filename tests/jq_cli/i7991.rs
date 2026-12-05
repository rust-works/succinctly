//! #7991: a NUL inside a string, in a read with no newline. jq 1.7.1 never sees a read's bytes from
//! its first NUL on (`fgets` measured by `strlen`, CVE-2026-33948), so the string runs on past the
//! NUL; jq 1.8.2 reads through it and rejects the control character at the closing quote. E2
//! (#7966) does not reproduce the cut, here as outside a string, so `succinctly jq` answers what
//! jq 1.7.1 answers over the same bytes with the NUL made `\u0001`, another control character: its
//! fault, and after it its reads (the `2` that starts jq 1.7.1's second 4,095-byte read).
//!
//! Every expectation was captured from `/usr/bin/jq` (1.7.1) over that twin; the comments give jq
//! 1.7.1's and 1.8.2's (`/opt/homebrew/bin/jq`) answers over the bytes themselves. Each is held on
//! a file, the file read whole, standard input from the file and a pipe, and the large input on
//! the windowed routes. The route helpers here are shared with `i7989.rs` and `i8226.rs`.

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Result;

use crate::small_window;

/// (stdout, stderr, exit status).
pub(super) type Answer = (String, String, i32);

/// The file each run logs the windowed routes it takes to (`SUCCINCTLY_DEBUG_JQ_ROUTE_LOG`): in the
/// test's own directory, since the tests of one file run at once in one process.
fn route_log(dir: &Path) -> PathBuf {
    dir.join("routes.log")
}

fn command(dir: &Path, args: &[&str], whole: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command
        .arg("jq")
        .args(args)
        .env("LC_ALL", "C")
        .env("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", route_log(dir))
        .env_remove("SUCCINCTLY_DEBUG_JQ_WHOLE_FILE");
    small_window::apply(&mut command);
    if whole {
        command.env("SUCCINCTLY_DEBUG_JQ_WHOLE_FILE", "1");
    }
    command
}

fn answer(output: std::process::Output) -> Answer {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// Whether the last run took a windowed route, the log cleared for the next.
fn windowed(dir: &Path) -> bool {
    let log = route_log(dir);
    let taken = std::fs::read_to_string(&log).is_ok_and(|s| !s.trim().is_empty());
    let _ = std::fs::remove_file(&log);
    taken
}

/// `succinctly jq ARGS FILES...`.
fn over_files(dir: &Path, args: &[&str], files: &[&Path], whole: bool) -> Result<Answer> {
    let output = command(dir, args, whole)
        .args(files)
        .stdin(Stdio::null())
        .output()?;
    Ok(answer(output))
}

/// `succinctly jq ARGS < FILE`.
fn over_stdin_file(dir: &Path, args: &[&str], file: &Path) -> Result<Answer> {
    let output = command(dir, args, false)
        .stdin(std::fs::File::open(file)?)
        .output()?;
    Ok(answer(output))
}

/// `succinctly jq ARGS` with `bytes` on an anonymous pipe.
fn over_pipe(dir: &Path, args: &[&str], bytes: &[u8]) -> Result<Answer> {
    let mut child = command(dir, args, false)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let owned = bytes.to_vec();
    let writer = std::thread::spawn(move || {
        // A run that stops reading early closes its end; that is not this test's failure.
        let _ = stdin.write_all(&owned);
    });
    let output = child.wait_with_output()?;
    writer.join().expect("the writer does not panic");
    Ok(answer(output))
}

/// `bytes` on a file, the file read whole, standard input from the file and a pipe: each answer
/// must be `want`. Returns whether the file and the pipe were both read in windows.
pub(super) fn every_route(
    tag: &str,
    dir: &Path,
    args: &[&str],
    bytes: &[u8],
    want: &Answer,
) -> Result<bool> {
    let file = dir.join(format!("{tag}.json"));
    std::fs::write(&file, bytes)?;
    windowed(dir);
    let in_file = over_files(dir, args, &[&file], false)?;
    let mut in_windows = windowed(dir);
    assert_eq!(&in_file, want, "{args:?}: a file");
    let whole = over_files(dir, args, &[&file], true)?;
    assert!(!windowed(dir), "{args:?}: the whole-file run is read whole");
    assert_eq!(&whole, want, "{args:?}: a file read whole");
    let stdin = over_stdin_file(dir, args, &file)?;
    windowed(dir);
    assert_eq!(&stdin, want, "{args:?}: standard input from the file");
    let piped = over_pipe(dir, args, bytes)?;
    in_windows &= windowed(dir);
    assert_eq!(&piped, want, "{args:?}: a pipe");
    Ok(in_windows)
}

/// `bytes` split into two files at `at`.
pub(super) fn two_files(
    tag: &str,
    dir: &Path,
    args: &[&str],
    bytes: &[u8],
    at: usize,
) -> Result<Answer> {
    let (a, b) = (
        dir.join(format!("{tag}-a.json")),
        dir.join(format!("{tag}-b.json")),
    );
    std::fs::write(&a, &bytes[..at])?;
    std::fs::write(&b, &bytes[at..])?;
    over_files(dir, args, &[&a, &b], false)
}

fn owned(stdout: &str, stderr: &str, status: i32) -> Answer {
    (stdout.to_string(), stderr.to_string(), status)
}

/// 4,091 spaces, a quote, a NUL, a quote, a space and `2`, with no newline: 4,096 bytes, so jq
/// 1.7.1's first read ends after the closing quote's space and its second read is the `2`.
fn nul_string_at_the_read_edge() -> Vec<u8> {
    let mut bytes = vec![b' '; 4091];
    bytes.extend_from_slice(b"\"\x00\" 2");
    bytes
}

const CONTROL: &str =
    "Invalid string: control characters from U+0000 through U+001F must be escaped";

#[test]
fn a_nul_in_a_string_is_jq_1_7_1_over_its_twin_on_every_route_7991() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = nul_string_at_the_read_edge();
    let fault = format!("{CONTROL} at line 1, column 4094");
    let rows: [(&[&str], Answer); 4] = [
        // jq 1.7.1: `Unfinished string at EOF at line 1, column 4093`; jq 1.8.2: this.
        (
            &["-c", "."],
            owned("", &format!("jq: parse error: {fault}\n"), 5),
        ),
        // Both releases as for `.`.
        (
            &["-c", "-s", "."],
            owned("", &format!("jq: parse error: {fault}\n"), 5),
        ),
        // jq 1.7.1: `["Unfinished string at EOF at line 1, column 4093","break",...]`; jq 1.8.2:
        // the fault and then `break`, its 4,091-byte read holding the `2` too.
        (
            &["-n", "-c", "[limit(6; repeat(try input catch .))]"],
            owned(
                &format!("[\"{fault}\",2,\"break\",\"break\",\"break\",\"break\"]\n"),
                "",
                0,
            ),
        ),
        // jq 1.7.1: `[...column 4093",[],"break","break"]`; jq 1.8.2: `[...column 4094",[],...]`.
        // The issue's `[2]` is this answer, not a value neither release prints.
        (
            &["-n", "-s", "-c", "[limit(4; repeat(try input catch .))]"],
            owned(&format!("[\"{fault}\",[2],\"break\",\"break\"]\n"), "", 0),
        ),
    ];
    for (args, want) in &rows {
        every_route("i7991", dir.path(), args, &bytes, want)?;
    }
    Ok(())
}

/// Two files, so each starts its own reads. Split in the spaces, the second file's first read ends
/// at its end, so the `2` goes with the fault. Split after the NUL, jq 1.7.1 cuts the first file's
/// last read at the NUL and the string closes in the second file: `""` and `2` (`["",2]` under
/// `-s`), a string that held a NUL read as empty, which is the corruption E2 refuses.
#[test]
fn a_nul_in_a_string_over_two_files_7991() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = nul_string_at_the_read_edge();
    let fault = format!("{CONTROL} at line 1, column 4094");
    let breaks = |values: &str, n: usize| {
        let mut out = format!("[\"{fault}\"{values}");
        for _ in 0..n {
            out.push_str(",\"break\"");
        }
        out + "]\n"
    };
    for at in [2000, 4092, 4093] {
        let plain = owned("", &format!("jq: parse error: {fault}\n"), 5);
        assert_eq!(
            two_files("i7991", dir.path(), &["-c", "."], &bytes, at)?,
            plain,
            "{at}"
        );
        assert_eq!(
            two_files("i7991", dir.path(), &["-c", "-s", "."], &bytes, at)?,
            plain,
            "{at}"
        );
        let trace = ["-n", "-c", "[limit(6; repeat(try input catch .))]"];
        assert_eq!(
            two_files("i7991", dir.path(), &trace, &bytes, at)?,
            owned(&breaks("", 5), "", 0),
            "{at}"
        );
        let slurp = ["-n", "-s", "-c", "[limit(4; repeat(try input catch .))]"];
        assert_eq!(
            two_files("i7991", dir.path(), &slurp, &bytes, at)?,
            owned(&breaks(",[]", 2), "", 0),
            "{at}"
        );
    }
    Ok(())
}

/// The same bytes after enough lines of `0` for the windowed routes: the line moves, nothing else.
#[test]
fn a_nul_in_a_string_after_a_large_input_7991() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let lines = small_window::MIN_BYTES / 2;
    let mut bytes = b"0\n".repeat(lines);
    bytes.extend_from_slice(&nul_string_at_the_read_edge());
    let fault = format!("{CONTROL} at line {}, column 4094", lines + 1);
    let error = owned("", &format!("jq: parse error: {fault}\n"), 5);
    let in_windows = every_route(
        "i7991",
        dir.path(),
        &["-c", "select(. != 0)"],
        &bytes,
        &error,
    )?;
    assert!(in_windows, "the file and the pipe are read in windows");
    every_route("i7991", dir.path(), &["-c", "-s", "length"], &bytes, &error)?;
    let trace = format!(
        "[limit({}; repeat(try input catch .))] | .[{lines}:]",
        lines + 4
    );
    every_route(
        "i7991",
        dir.path(),
        &["-n", "-c", &trace],
        &bytes,
        &owned(&format!("[\"{fault}\",2,\"break\",\"break\"]\n"), "", 0),
    )?;
    // jq 1.8.2: `[...,[LINES,0],"break"]`, the slurp ending at the fault's read.
    let slurp = "[limit(3; repeat(try input catch .))] | map(if type == \"array\" then [length, .[-1]] end)";
    every_route(
        "i7991",
        dir.path(),
        &["-n", "-s", "-c", slurp],
        &bytes,
        &owned(
            &format!("[\"{fault}\",[{},2],\"break\"]\n", lines + 1),
            "",
            0,
        ),
    )?;
    Ok(())
}
