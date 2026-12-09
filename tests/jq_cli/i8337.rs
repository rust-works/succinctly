//! #8337: the call machine's read-share switch uses the ski-rental break-even (`READ_PERMILLE = 60`)
//! and per-slice `(min, max)` distinct-node tracking (`FreshTracker`).
//!
//! - A short re-read loop over a large document stays lazy (where the old 2‰ share switched and
//!   paid full materialization).
//! - The same re-read loop over a smaller document still switches to the materialized root.
//! - A `.meta`-first walk (reading near EOF before walking `.users[]`) and a reverse walk both
//!   stay on the index even when `READ_PERMILLE` is lowered to `2`.
//!
//! Expected outputs verified against `/usr/bin/jq` 1.7.1 (`-c`).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";
const READ_PERMILLE_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_READ_PERMILLE";
const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

fn users_doc(count: usize) -> String {
    let users: Vec<String> = (0..count)
        .map(|i| format!(r#"{{"id":{i},"age":{}}}"#, 20 + (i % 50)))
        .collect();
    format!(r#"{{"users":[{}],"meta":{{"k":"v"}}}}"#, users.join(",")) + "\n"
}

/// Run `succinctly jq -c <filter> <file>` with optional `READ_PERMILLE` override and return
/// `(stdout, stderr, exit_code, document_log_lines)`.
fn run_logged(
    filter: &str,
    file: &Path,
    dir: &Path,
    permille: Option<&str>,
) -> Result<(String, String, i32, Vec<String>)> {
    let log = dir.join("i8337.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .arg("-c")
                .arg(filter)
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, &log)
                .env_remove(READ_PERMILLE_ENV);
            if let Some(pm) = permille {
                command.env(READ_PERMILLE_ENV, pm);
            }
            command
        },
        None,
    )?;
    let lines = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        lines,
    ))
}

/// A short re-read loop stays lazy on a large document (~60,006 nodes, share ~3,600 reads) and
/// still switches on a small document (~5,006 nodes, share ~300 reads) (#8337).
#[test]
fn short_reread_loop_stays_lazy_on_large_doc_and_switches_on_small_doc_8337() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let small = dir.path().join("small.json");
    let large = dir.path().join("large.json");
    // Each `{"id":i,"age":a}` is 5 BP nodes -> 1,000 records ≈ 5,006 nodes (> 4,096);
    // 12,000 records ≈ 60,006 nodes (60‰ share ≈ 3,600 reads; 2‰ share ≈ 120 reads).
    std::fs::write(&small, users_doc(1_000))?;
    std::fs::write(&large, users_doc(12_000))?;

    let loop_a = format!("{D}[range(1500) as $i | .users[$i % 10] | .age | d(0)] | length");
    let lim3 = format!("{D}[range(300) as $i | (.users | limit(3; .[])) | d(0)] | length");

    // Small doc: ~3,000 reads > share (~300) and > 16 * 10 -> switches at default 60‰.
    let (out, err, code, log) = run_logged(&loop_a, &small, dir.path(), None)?;
    assert_eq!((out.as_str(), err.as_str(), code), ("1500\n", "", 0));
    assert_eq!(log.first().map(String::as_str), Some("document"));
    assert!(
        log.iter().any(|l| l == "switched"),
        "small doc should switch: {log:?}"
    );

    // Large doc: ~3,000 reads < share (~3,600) -> stays lazy at default 60‰.
    let (out, err, code, log) = run_logged(&loop_a, &large, dir.path(), None)?;
    assert_eq!((out.as_str(), err.as_str(), code), ("1500\n", "", 0));
    assert_eq!(log.first().map(String::as_str), Some("document"));
    assert!(
        !log.iter().any(|l| l == "switched"),
        "large doc short loop should stay lazy at 60‰: {log:?}"
    );

    // Same query on the large doc with the old 2‰ share DOES switch (~120 reads).
    let (out, err, code, log) = run_logged(&loop_a, &large, dir.path(), Some("2"))?;
    assert_eq!((out.as_str(), err.as_str(), code), ("1500\n", "", 0));
    assert!(
        log.iter().any(|l| l == "switched"),
        "large doc short loop should switch under old 2‰ override: {log:?}"
    );

    // `limit(3; .[])` short loop on the large doc stays lazy at default 60‰ (~1,200 reads < ~3,600).
    let (out, err, code, log) = run_logged(&lim3, &large, dir.path(), None)?;
    assert_eq!((out.as_str(), err.as_str(), code), ("900\n", "", 0));
    assert_eq!(log.first().map(String::as_str), Some("document"));
    assert!(
        !log.iter().any(|l| l == "switched"),
        "lim3 short loop should stay lazy at 60‰: {log:?}"
    );

    Ok(())
}

/// Touching a trailing field (`.meta`) before walking `.users[]` and walking `.users` in reverse
/// both stay on the index, even at `READ_PERMILLE=2` where a single `furthest` watermark pinned
/// `fresh = 1` and triggered a false switch (#8337).
#[test]
fn meta_first_and_reverse_walks_stay_on_the_index_8337() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("users.json");
    // 2,000 records ≈ 10,006 nodes (60‰ share = 600, 2‰ share = 20).
    std::fs::write(&file, users_doc(2_000))?;

    let meta_first =
        format!("{D}.meta.k as $k | [.users[] | select(.id >= 0) | .age | d(0)] | length");
    let reverse = format!("{D}[range(1999; -1; -1) as $i | .users[$i] | .age | d(0)] | length");

    for (label, program) in [("meta_first", &meta_first), ("reverse", &reverse)] {
        for permille in [None, Some("2")] {
            let (out, err, code, log) = run_logged(program, &file, dir.path(), permille)?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                ("2000\n", "", 0),
                "{label} (permille={permille:?})"
            );
            assert_eq!(log.first().map(String::as_str), Some("document"));
            assert!(
                !log.iter().any(|l| l == "switched"),
                "{label} falsely switched (permille={permille:?}): {log:?}"
            );
        }
    }
    Ok(())
}
