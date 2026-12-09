//! #7024: a pipe on standard input that holds 4 MiB or more is read a window at a time under the plain
//! filter, and its first fault is found as its windows are read, since a pipe cannot be read again for
//! it. Every row is checked against the same bytes read whole: the pipe named as `/dev/stdin`, which
//! the windowed routes decline (it names a descriptor the run already holds), so stdout, stderr (with
//! that name read as `<stdin>`) and the exit status are the whole-file route's.
//!
//! In a debug build the streams are a sixteenth of the size and the binary's window is 64 KiB
//! (`small_window`, #7376); a release build runs the same rows over the shipped window.

#![cfg(unix)]

use anyhow::Result;

use crate::small_window::{self, scaled, spawn_jq as spawn_jq_deadline, WINDOW};

const LINES: usize = scaled(60_000);

fn lines(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            format!(
                "{{\"id\":{i},\"name\":\"user {i}\",\"email\":\"user{i}@example.com\",\"tags\":[\"a\",\"b\",\"c\"],\"score\":{}}}",
                i % 1000
            )
        })
        .collect()
}

fn join(lines: &[String]) -> Vec<u8> {
    let mut bytes = lines.join("\n").into_bytes();
    bytes.push(b'\n');
    bytes
}

/// `succinctly jq ARGS` over `bytes` on a pipe, read the windowed way and the whole way: the stdout,
/// stderr and exit status of the windowed run, once they are checked to be the whole run's.
fn same(args: &[&str], bytes: &[u8]) -> Result<(String, String, i32)> {
    let (windowed, windowed_status) = spawn_jq_deadline(args, Some(bytes))?;
    let mut whole_args = args.to_vec();
    whole_args.push("/dev/stdin");
    let (whole, whole_status) = spawn_jq_deadline(&whole_args, Some(bytes))?;
    let whole_err = String::from_utf8_lossy(&whole.stderr).replace("/dev/stdin", "<stdin>");
    let err = String::from_utf8_lossy(&windowed.stderr).into_owned();
    assert!(
        windowed.stdout == whole.stdout,
        "{args:?}: stdout differs ({} and {} bytes)",
        windowed.stdout.len(),
        whole.stdout.len()
    );
    assert_eq!(err, whole_err, "{args:?}: stderr");
    assert_eq!(windowed_status, whole_status, "{args:?}: exit status");
    Ok((
        String::from_utf8_lossy(&windowed.stdout).into_owned(),
        err,
        windowed_status,
    ))
}

#[test]
fn a_pipe_reads_as_the_whole_stream_does_7024() -> Result<()> {
    let clean = join(&lines(LINES));
    assert!(clean.len() > small_window::MIN_BYTES + WINDOW);
    let mod_name = format!("select(.id % {} == 0) | .name", LINES / 6 + 1);
    let last = format!("select(.id == {}) | .name", LINES - 1);
    for args in [
        &["-c", "."][..],
        &["-r", mod_name.as_str()],
        &["-c", "select(.score > 990) | .id"],
        &["-e", last.as_str()],
        &["-e", ".id == 0"],
    ] {
        same(args, &clean)?;
    }
    // The line a runtime error names.
    let mid = LINES / 2;
    let boom = format!("if .id == {mid} then error(\"boom\") else empty end");
    let (_, err, _) = same(&["-c", &boom], &clean)?;
    assert_eq!(err, format!("jq: error (at <stdin>:{}): boom\n", mid + 1));
    // A BOM at the front.
    let mut bom = b"\xef\xbb\xbf".to_vec();
    bom.extend(&clean);
    same(&["-c", "select(.id == 0) | .name"], &bom)?;
    Ok(())
}

/// The stream's first fault is jq's, even where it is in a document the filter never read and the run
/// passed long before the end (a filter validates only what it reads, #2103): the window that held it
/// is gone by the time the fault is worded.
#[test]
fn a_pipe_words_the_first_fault_after_its_window_is_gone_7024() -> Result<()> {
    let step = LINES / 3;
    let pick_name = format!("select(.id % {step} == 0) | .name");
    // A fault in a member `.name` never reads, then a stream that ends inside a document.
    let mut early = lines(LINES);
    early[1] = "{\"id\":1,\"name\":\"user 1\",\"tags\":[1 2]}".to_string();
    let mut early = join(&early);
    early.extend_from_slice(b"{\"id\":");
    let (out, err, status) = same(&["-r", &pick_name], &early)?;
    assert_eq!(out, format!("user 0\nuser {step}\nuser {}\n", 2 * step));
    assert_eq!(
        err,
        "jq: parse error: Expected separator between values at line 2, column 36\n"
    );
    assert_ne!(status, 0);
    // `-c .` reads it, and stops there.
    let (out, err, _) = same(&["-c", "."], &early)?;
    assert_eq!(out.lines().count(), 1);
    assert!(err.contains("at line 2, column 36"), "{err}");
    // A fault late in the stream, and one at its end only.
    let late_at = LINES * 5 / 6;
    let mut late = lines(LINES);
    late[late_at] = format!("{{\"id\":{late_at},\"name\":\"x\",\"k\" 1}}");
    same(&["-r", &pick_name], &join(&late))?;
    let mut cut = join(&lines(LINES));
    cut.extend_from_slice(b"{\"id\":1,");
    let pick_last = format!("select(.id == {}) | .id", LINES - 1);
    let (_, err, _) = same(&["-c", &pick_last], &cut)?;
    assert!(err.contains("at EOF"), "{err}");
    Ok(())
}

/// Columns are counted in the bytes as read, so a fault after bytes that are not UTF-8 is placed past
/// them, not past their substitution; and a document past jq's depth limit is refused where jq refuses it.
#[test]
fn a_pipe_counts_a_fault_in_the_bytes_as_read_7024() -> Result<()> {
    let step = LINES / 3;
    let pick_id = format!("select(.id % {step} == 0) | .id");
    let utf8_at = LINES * 2 / 3;
    let mut bytes = join(&lines(LINES));
    let needle = format!("user {utf8_at}").into_bytes();
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
        .unwrap();
    bytes.splice(at..at, *b"\xff\xfe\xfd");
    let pick_utf8 = format!("select(.id == {utf8_at}) | .name");
    same(&["-c", &pick_utf8], &bytes)?;
    let out_at = LINES * 3 / 4;
    let mut outside = lines(LINES);
    outside[out_at] = format!("{{\"id\":{out_at},\"name\":\"n\",\"v\":\u{0}\u{1}}}");
    let mut outside = join(&outside);
    let at = outside.windows(5).position(|w| w == b"\"v\":\0").unwrap() + 4;
    outside.splice(at..at + 2, *b"\xff\xff");
    let (_, err, _) = same(&["-c", &pick_id], &outside)?;
    assert!(err.contains(&format!("line {}", out_at + 1)), "{err}");
    let deep_at = LINES / 2;
    let mut deep = lines(LINES);
    deep[deep_at] = format!(
        "{{\"id\":{deep_at},\"d\":{}{}}}",
        "[".repeat(300),
        "]".repeat(300)
    );
    let (_, err, _) = same(&["-c", &pick_id], &join(&deep))?;
    assert!(err.contains("Exceeds depth limit for parsing"), "{err}");
    Ok(())
}

/// A pipe under two windows is read whole, as before: the probe hands what it read to that route. One of
/// exactly the threshold and one a byte either side read the same.
#[test]
fn a_short_pipe_and_the_threshold_read_the_same_7024() -> Result<()> {
    const MIN: usize = 2 * WINDOW;
    let clean = join(&lines(LINES));
    let line_end = |near: usize| clean[..near].iter().rposition(|&b| b == b'\n').unwrap() + 1;
    let step = LINES / 7;
    let pick = format!("select(.id % {step} == 0) | .id");
    for len in [
        scaled(10_000).max(1_000),
        line_end(MIN),
        MIN - 1,
        MIN,
        MIN + 1,
        small_window::MIN_BYTES,
    ] {
        let (_, _, status) = same(&["-c", &pick], &clean[..len])?;
        // A cut that is not at a line end leaves a document open at the end of the stream.
        assert_eq!(status == 0, clean[len - 1] == b'\n', "length {len}");
    }
    Ok(())
}
