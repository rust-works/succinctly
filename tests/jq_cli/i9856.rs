//! #9856: `--seq` on files with long abandoned `WaitingForRs` stretches matches `/usr/bin/jq`
//! 1.7.1 (NUL count follows E2 #7966) while streaming in O(1) memory on the windowed route.

#![cfg(unix)]

use anyhow::Result;

use crate::{small_window, spawn_with_signal_retry, succinctly_bin};

/// 4095-byte `fgets` chunks spanning > 2 windows in debug and release builds.
const BIG: usize = (2 * small_window::WINDOW / 4095 + 2) * 4095;

fn run_seq(dir: &std::path::Path, filt: &str, files: &[&str]) -> Result<(String, String, String)> {
    let log = dir.join("route.log");
    let _ = std::fs::remove_file(&log);
    let log_path = log.to_string_lossy().into_owned();
    let window = small_window::WINDOW.to_string();
    let (out, code) = spawn_with_signal_retry(
        || {
            let mut cmd = std::process::Command::new(succinctly_bin());
            cmd.args(["jq", "--seq", "-c", filt]).args(files);
            cmd.current_dir(dir).env("LC_ALL", "C");
            cmd.env("SUCCINCTLY_DEBUG_JQ_ROUTE_LOG", &log_path);
            if cfg!(debug_assertions) {
                cmd.env(small_window::ENV, &window);
            }
            cmd
        },
        None,
    )?;
    assert_eq!(code, 0, "expected exit 0 for {files:?}");
    let route = std::fs::read_to_string(&log).unwrap_or_default();
    let stdout = String::from_utf8(out.stdout)?;
    let stderr = String::from_utf8(out.stderr)?;
    Ok((stdout, stderr, route))
}

fn ign(msg: &str) -> String {
    format!("jq: ignoring parse error: {msg}\n")
}

#[test]
fn seq_abandoned_no_rs_and_late_rs_9856() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let a = |n| vec![b'a'; n];
    let (lines, nul_reps) = (BIG / 8 + 1, BIG / 6 + 1);
    let nul = b"a\xff\x80\xc3(\x00".repeat(nul_reps);
    let eof = |l, c| {
        ign(&format!(
            "Unfinished abandoned text at EOF at line {l}, column {c}"
        ))
    };
    let check = |name: &str, filt: &str, parts: &[&[u8]], out_w: &str, err_w: &str| -> Result<()> {
        let f = format!("{name}.seq");
        std::fs::write(dir.path().join(&f), parts.concat())?;
        let (out, err, route) = run_seq(dir.path(), filt, &[&f])?;
        let want_route = if filt == "." { "seq\n" } else { "seq-walk\n" };
        assert_eq!(route, want_route, "{name}");
        assert_eq!((out.as_str(), err.as_str()), (out_w, err_w), "{name}");
        Ok(())
    };
    let ln = "[input_line_number, .]";
    let obj = b"\x1e{\"a\":1}\n";
    let pad = b"\x1e{\"a\":1}          \n";
    let o1 = "\x1e{\"a\":1}\n";
    let o12 = "\x1e{\"a\":1}\n\x1e{\"b\":2}\n";
    let e1 = eof(1, BIG + 123);
    let tok_err = ign(&format!(
        "Invalid numeric literal at EOF at line 1, column {BIG}"
    ));
    let num_err = ign(&format!(
        "Potentially truncated top-level numeric value at EOF at line 1, column {}",
        BIG + 1238
    ));
    let rec_err = format!(
        "{}{}",
        ign("Unmatched '}' at line 2, column 2 (need RS to resync)"),
        ign(&format!("Truncated value at line 2, column {}", BIG + 3))
    );
    let multi = b"{\"a\":1}\n".repeat(lines);
    let (bom, bad) = (b"\xef\xbb\xbf".as_slice(), b"\xef\xbb".as_slice());
    let (l0, l1, ok) = (
        "\x1e[0,{\"a\":1}]\n",
        "\x1e[1,{\"a\":1}]\n",
        "\x1e{\"ok\":true}\n",
    );
    let (eh, b2) = (
        b"\x1e{\"a\":1}\n\x1e}".as_slice(),
        b"\x1e{\"b\":2}\n".as_slice(),
    );
    check("single_no_rs", ".", &[&a(BIG + 123)], "", &e1)?;
    check("multi_no_rs", ".", &[&multi], "", &eof(lines + 1, 0))?;
    check("bom_no_rs", ".", &[bom, &a(BIG + 123)], "", &e1)?;
    check("bad_bom_sp", ".", &[bad, &vec![b' '; BIG]], "", "")?;
    check("bad_bom_tok", ".", &[bad, &a(BIG)], "", &tok_err)?;
    check("utf8_nul_no_rs", ".", &[&nul], "", &eof(1, nul_reps * 6))?;
    check("aligned_rs", ".", &[&a(BIG), obj], o1, "")?;
    check("fgets_same", ln, &[&a(BIG + 4080), obj], l1, "")?;
    check("fgets_next", ln, &[&a(BIG + 4080), pad], l0, "")?;
    check("bom_fgets", ln, &[bom, &a(BIG + 4077), pad], l0, "")?;
    check(
        "trunc_num",
        ".",
        &[&a(BIG + 1234), b"\x1e123"],
        "",
        &num_err,
    )?;
    check("utf8_nul_rs", ".", &[&nul, ok.as_bytes()], ok, "")?;
    check("err_long_rs", ".", &[eh, &a(BIG), b2], o12, &rec_err)?;
    Ok(())
}

#[test]
fn seq_multi_file_abandoned_and_error_tails_9856() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let big = small_window::MIN_BYTES + 1024;
    std::fs::write(dir.path().join("no_rs.seq"), vec![b'a'; big])?;
    std::fs::write(dir.path().join("ok.seq"), b"\x1e{\"b\":2}\n")?;
    let (out, err, _) = run_seq(dir.path(), ".", &["no_rs.seq", "ok.seq"])?;
    assert_eq!((out.as_str(), err.as_str()), ("\x1e{\"b\":2}\n", ""));

    let err_tail = [&b"\x1e{\"a\":1}\n\x1e}"[..], &vec![b'a'; big]].concat();
    std::fs::write(dir.path().join("err.seq"), &err_tail)?;
    let (out, err, route) = run_seq(dir.path(), ".", &["err.seq", "ok.seq"])?;
    let want = format!(
        "{}{}",
        ign("Unmatched '}' at line 2, column 2 (need RS to resync)"),
        ign(&format!("Truncated value at line 2, column {}", big + 3))
    );
    assert_eq!(route, "seq\n");
    assert_eq!(out, "\x1e{\"a\":1}\n\x1e{\"b\":2}\n");
    assert_eq!(err, want);
    Ok(())
}
