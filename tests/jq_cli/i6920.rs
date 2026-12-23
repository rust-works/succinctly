//! #6920: `succinctly jq` reads one big regular file a window at a time on the plain route (no `-n`,
//! nothing that reads `input`), so its peak memory no longer grows with the file. A window ends at a
//! line break, a document that does not scan is read on before it counts as a fault, and the lines
//! dropped are counted, so every row here is what the same bytes give on stdin, which the whole-file
//! route reads: stdout, stderr (with the file's name for stdin's) and the exit status.
//!
//! The files are over four windows (4 MiB on the 1 MiB window this file was written for, 256 KiB on
//! the 64 KiB debug window via `small_window`, #7376; a release build runs the shipped 256 KiB
//! window). `windowed_plain_file_takes_only_a_lone_regular_file_6920` in `jq_runner/tests.rs` pins which
//! runs take it.

use anyhow::Result;

use crate::small_window::{self, scaled, spawn_jq};

/// How many lines the fixtures have: about 6.6 MiB on the 1 MiB window, scaled with `small_window`
/// so every build stays well over four windows.
const LINES: usize = scaled(60_000);

/// `count` lines of `{"id":N,"name":"user N",...}`.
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

/// The run over `bytes` as a file and as stdin, compared; the stdout and stderr of the file's run.
fn same_as_stdin(bytes: &[u8], args: &[&str]) -> Result<(String, String, i32)> {
    assert!(
        bytes.len() > small_window::MIN_BYTES,
        "the file must be over the windowed route's minimum"
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("big.json");
    std::fs::write(&path, bytes)?;
    let name = path.to_string_lossy().into_owned();
    let mut with_file: Vec<&str> = args.to_vec();
    with_file.push(&name);
    let (file, file_status) = spawn_jq(&with_file, None)?;
    let (stdin, stdin_status) = spawn_jq(args, Some(bytes))?;
    let file_err = String::from_utf8_lossy(&file.stderr).replace(&name, "<stdin>");
    let stdin_err = String::from_utf8_lossy(&stdin.stderr).into_owned();
    assert!(
        file.stdout == stdin.stdout,
        "{args:?}: stdout differs ({} and {} bytes)",
        file.stdout.len(),
        stdin.stdout.len()
    );
    assert_eq!(file_err, stdin_err, "{args:?}: stderr");
    assert_eq!(file_status, stdin_status, "{args:?}: exit status");
    Ok((
        String::from_utf8_lossy(&file.stdout).into_owned(),
        file_err,
        file_status,
    ))
}

#[test]
fn a_clean_file_reads_as_its_bytes_on_stdin_do_6920() -> Result<()> {
    let bytes = join(&lines(LINES));
    let mod_id = format!("select(.id % {} == 0) | .id", LINES / 8 + 1);
    let mod_name = format!("select(.id % {} == 0) | .name", LINES / 6 + 1);
    let tail = format!("select(.id > {})", LINES - 10);
    let last = format!("select(.id == {}) | .name", LINES - 1);
    for args in [
        &["-c", mod_id.as_str()][..],
        &["-r", mod_name.as_str()],
        &["-c", tail.as_str()],
        &["-e", last.as_str()],
        &["-c", ".tags | length", "--arg", "x", "1"],
    ] {
        let (out, err, status) = same_as_stdin(&bytes, args)?;
        assert_eq!((err.as_str(), status), ("", 0), "{args:?}");
        assert!(!out.is_empty(), "{args:?} selects something");
    }
    // The identity fast path writes every document's bytes.
    let (out, _, status) = same_as_stdin(&bytes, &["-c", "."])?;
    assert_eq!(status, 0);
    assert_eq!(out.lines().count(), LINES);
    assert!(out.ends_with(&format!("\"score\":{}}}\n", (LINES - 1) % 1000)));
    Ok(())
}

#[test]
fn a_runtime_error_names_the_line_it_is_on_6920() -> Result<()> {
    let bytes = join(&lines(LINES));
    let mid = LINES / 2;
    let boom = format!("if .id == {mid} then error(\"boom\") else empty end");
    // The error names jq's line: the count through the read that completes the document.
    let (out, err, status) = same_as_stdin(&bytes, &["-c", &boom])?;
    assert_eq!(
        (out.as_str(), err.as_str()),
        (
            "",
            format!("jq: error (at <stdin>:{}): boom\n", mid + 1).as_str()
        )
    );
    let _ = status;
    // Many errors, on lines in several windows.
    let step = LINES / 7;
    let many = format!("if .id % {step} == 0 and .id > 0 then error(\"boom\") else empty end");
    let (_, err, status) = same_as_stdin(&bytes, &["-c", &many])?;
    let _ = status;
    assert_eq!(
        err.lines().collect::<Vec<_>>(),
        (step..LINES)
            .step_by(step)
            .map(|n| format!("jq: error (at <stdin>:{}): boom", n + 1))
            .collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn a_fault_after_many_documents_is_worded_as_jq_words_it_6920() -> Result<()> {
    let mid_at = LINES / 2;
    let step = LINES / 6;
    let mut mid = lines(LINES);
    mid[mid_at] = "}".to_string();
    let pick = format!("select(.id % {step} == 0) | .id");
    let (out, err, status) = same_as_stdin(&join(&mid), &["-c", &pick])?;
    assert_eq!(
        out,
        (0..mid_at)
            .step_by(step)
            .map(|n| format!("{n}\n"))
            .collect::<String>()
    );
    assert_eq!(
        err,
        format!(
            "jq: parse error: Unmatched '}}' at line {}, column 1\n",
            mid_at + 1
        )
    );
    assert_ne!(status, 0);

    // A document the file ends inside.
    let mut eof = lines(LINES);
    eof.push("{\"id\":1,".to_string());
    let bytes = join(&eof);
    let last_filter = format!("select(.id == {}) | .id", LINES - 1);
    let (out, err, status) = same_as_stdin(&bytes[..bytes.len() - 1], &["-c", &last_filter])?;
    assert_eq!(out, format!("{}\n", LINES - 1));
    assert!(err.contains("Unfinished JSON term"), "{err:?}");
    assert_eq!(status, 5);

    // A number the fault's own byte completes is never read.
    let mut bare = lines(LINES);
    bare[mid_at] = "12}".to_string();
    let before_mid = format!("select(.id == {}) | .id", mid_at - 1);
    let (out, err, status) = same_as_stdin(&join(&bare), &["-c", &before_mid])?;
    assert_eq!(out, format!("{}\n", mid_at - 1));
    assert!(err.contains("Unmatched '}'"), "{err:?}");
    assert_eq!(status, 5);
    // The `12` itself is never read: no document of the stream is a number.
    let (out, _, _) = same_as_stdin(&join(&bare), &["-c", "select(type == \"number\")"])?;
    assert_eq!(out, "");
    Ok(())
}

#[test]
fn a_bom_and_bytes_that_are_not_utf8_read_as_they_do_whole_6920() -> Result<()> {
    let mut with_bom = b"\xef\xbb\xbf".to_vec();
    with_bom.extend(join(&lines(LINES)));
    let (out, _, status) = same_as_stdin(&with_bom, &["-c", "select(.id == 0) | .name"])?;
    assert_eq!((out.as_str(), status), ("\"user 0\"\n", 0));

    let mut bytes = join(&lines(LINES));
    let (l1, l2, l3) = (LINES / 6, LINES * 5 / 12, LINES * 2 / 3);
    // A lone 0xff inside a string, a truncated multi-byte character and a stray byte, in three windows.
    for (line, patch) in [(l1, &b"\xff"[..]), (l2, b"\xe2\x82"), (l3, b"\xc3")] {
        let needle = format!("\"user {line}\"").into_bytes();
        let at = bytes
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
            .unwrap();
        let mut patched = bytes[..=at].to_vec();
        patched.extend_from_slice(patch);
        patched.extend_from_slice(&bytes[at + 1..]);
        bytes = patched;
    }
    let pick = format!("select(.id == {l1} or .id == {l2} or .id == {l3}) | .name");
    let (out, err, status) = same_as_stdin(&bytes, &["-c", &pick])?;
    assert_eq!(status, 0, "{err:?}");
    // Each run of invalid bytes inside a string becomes one U+FFFD, in three different windows.
    assert_eq!(
        out,
        format!("\"\u{fffd}user {l1}\"\n\"\u{fffd}user {l2}\"\n\"\u{fffd}user {l3}\"\n")
    );

    // Invalid bytes early, and a refusal late: the depth message is worded from the file as jq's
    // parser read it, which a window that was substituted cannot give.
    let mut deep = lines(LINES);
    deep[LINES / 2] = format!("{}{}", "[".repeat(300), "]".repeat(300));
    let mut bytes = join(&deep);
    let at = bytes.windows(8).position(|w| w == b"\"user 5\"").unwrap();
    let mut patched = bytes[..=at].to_vec();
    patched.push(0xff);
    patched.extend_from_slice(&bytes[at + 1..]);
    bytes = patched;
    let (out, err, status) = same_as_stdin(&bytes, &["-c", "select(.id) | .id"])?;
    assert_eq!(out.lines().count(), LINES / 2);
    assert!(err.contains("Exceeds depth limit"), "{err:?}");
    assert_ne!(status, 0);
    Ok(())
}

#[test]
fn documents_that_span_lines_and_share_them_read_as_they_do_whole_6920() -> Result<()> {
    // Pretty-printed documents: a window must not cut one in two. Leading spaces shift record
    // boundaries so the probe's first block ends inside a multi-line object (#7376).
    let pretty_count = scaled(110_000);
    let mut pretty = b"               ".to_vec();
    pretty.extend(
        (0..pretty_count)
            .map(|i| format!("{{\n  \"id\": {i},\n  \"tags\": [\n    1,\n    2\n  ]\n}}\n"))
            .collect::<String>()
            .into_bytes(),
    );
    let pretty_step = pretty_count / 5;
    let pick_pretty = format!("select(.id % {pretty_step} == 0) | .id");
    let (out, err, status) = same_as_stdin(&pretty, &["-c", &pick_pretty])?;
    assert_eq!(
        (out.as_str(), err.as_str(), status),
        (
            (0..pretty_count)
                .step_by(pretty_step)
                .map(|n| format!("{n}\n"))
                .collect::<String>()
                .as_str(),
            "",
            0
        )
    );
    // One line holding every document.
    let one_count = scaled(450_000);
    let one_line: Vec<u8> = (0..one_count)
        .map(|i| format!("{{\"id\":{i}}} "))
        .collect::<String>()
        .into_bytes();
    let last_one = format!("select(.id == {}) | .id", one_count - 1);
    let (out, _, status) = same_as_stdin(&one_line, &["-c", &last_one])?;
    assert_eq!(
        (out.as_str(), status),
        (format!("{}\n", one_count - 1).as_str(), 0)
    );
    // One document bigger than eight windows, between two small ones (so the reader grows to the
    // eight-window cap and then reads the rest of the file once).
    let mut big = b"{\"first\":1}\n[".to_vec();
    let mut count = 0usize;
    let target = 8 * small_window::WINDOW + 4096;
    while big.len() < target {
        big.extend_from_slice(format!("{count},").as_bytes());
        count += 1;
    }
    big.extend_from_slice(b"0]\n{\"last\":2}\n");
    let (out, _, status) = same_as_stdin(
        &big,
        &["-c", "if type == \"object\" then . else length end"],
    )?;
    assert_eq!(
        (out.as_str(), status),
        (
            format!("{{\"first\":1}}\n{}\n{{\"last\":2}}\n", count + 1).as_str(),
            0
        )
    );
    Ok(())
}

#[test]
fn a_document_past_the_depth_limit_is_refused_where_it_is_6920() -> Result<()> {
    let mid = LINES / 2;
    let mut deep = lines(LINES);
    deep[mid] = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
    let (out, err, status) = same_as_stdin(&join(&deep), &["-c", "select(.id) | .id"])?;
    assert!(
        out.starts_with("0\n1\n2\n"),
        "{:?}",
        &out[..out.len().min(20)]
    );
    assert_eq!(out.lines().count(), mid);
    assert!(err.contains("Exceeds depth limit"), "{err:?}");
    assert!(err.contains(&format!("at line {}", mid + 1)), "{err:?}");
    assert_ne!(status, 0);
    Ok(())
}

/// A named pipe is read as it always was: the route's gate must not open it first, which would pair
/// with the writer, close, and leave nothing for the open that reads (`jq . <(cmd)` is this).
#[cfg(unix)]
#[test]
fn a_named_pipe_still_delivers_its_bytes_6920() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Written after the reader has had time to be started: a gate that opened the pipe and dropped it
    // would have paired with this open and closed it on the writer. The pipe and the run's deadline are
    // `fifo_feed`'s (#7304), and so is the retry the run had through `spawn_jq` (a spawn that finds no
    // binary, a child killed by a signal), which makes a new pipe for each attempt (#7314).
    let (output, status) = crate::fifo_feed::output_retrying(|attempt| {
        let fifo = dir.path().join(format!("pipe{attempt}"));
        let feed = crate::fifo_feed::Feed::after(
            fifo.clone(),
            b"{\"a\":1}\n{\"a\":2}\n".to_vec(),
            std::time::Duration::from_millis(300),
        );
        let mut command = std::process::Command::new(crate::succinctly_bin());
        command
            .args(["jq", "-c", ".a"])
            .arg(&fifo)
            .env("LC_ALL", "C");
        (command, vec![feed])
    })?;
    assert_eq!(
        (String::from_utf8_lossy(&output.stdout).as_ref(), status),
        ("1\n2\n", 0)
    );
    Ok(())
}

/// `/dev/stdin` names a descriptor the run already holds: it reads as stdin does, a fault included.
#[cfg(unix)]
#[test]
fn dev_stdin_reads_as_stdin_does_6920() -> Result<()> {
    let at = LINES / 3;
    let step = LINES / 6;
    let mut with_fault = lines(LINES);
    with_fault[at] = "}".to_string();
    let bytes = join(&with_fault);
    let pick = format!("select(.id % {step} == 0) | .id");
    let args = ["-c", pick.as_str()];
    let (plain, plain_status) = spawn_jq(&args, Some(&bytes))?;
    let (aliased, aliased_status) = spawn_jq(&[args[0], args[1], "/dev/stdin"], Some(&bytes))?;
    assert_eq!(plain.stdout, aliased.stdout);
    assert_eq!(plain_status, aliased_status);
    assert!(String::from_utf8_lossy(&aliased.stderr)
        .contains(&format!("Unmatched '}}' at line {}", at + 1)));
    Ok(())
}

/// A big file that is one line (a minified document) is read as whole: correct, and the window
/// reader neither searches it again after every read nor holds more than it did.
#[test]
fn a_minified_document_reads_as_it_does_whole_6920() -> Result<()> {
    let count = scaled(100_000);
    let step = count / 10;
    let one_line = format!(
        "{{\"users\":[{}]}}",
        (0..count)
            .map(|n| format!("{{\"id\":{n},\"name\":\"user {n}\",\"tags\":[\"a\",\"b\"]}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let pick = format!(".users | map(select(.id % {step} == 0) | .id)");
    let (out, err, status) = same_as_stdin(one_line.as_bytes(), &["-c", &pick])?;
    let want: Vec<String> = (0..count).step_by(step).map(|n| n.to_string()).collect();
    assert_eq!(
        (out.as_str(), err.as_str(), status),
        (format!("[{}]\n", want.join(",")).as_str(), "", 0)
    );
    Ok(())
}
