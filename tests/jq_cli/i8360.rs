//! #8360: `[.[]]` over an array of containers is linear on the call machine. The leaf that copies
//! every element registered each one in the run's document memo, and the memo switched to the
//! materialized root past 64 registered subtrees only after the leaf returned. Every copy scanned
//! what was registered before it, so 40,000 pairs took 44G instructions (4x per doubling), where
//! the shipped route takes 36M. The memo now switches when it registers its 65th subtree, so the
//! embed table never holds more than 65 of its entries. The document log's `entries=N` line,
//! written as a run switches, says how many the table held then; before the fix it held one per
//! element. The expected answers were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the
//! same programs and input.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// The most entries the embed table holds when a run switches: the memo's 64 separate subtrees
/// and the one that takes it past them (`doc_memo::ENTRIES + 1`).
const MOST_ENTRIES: usize = 65;

/// `(stdout, document log lines)` of `succinctly jq -c <program> <file>` with the call machine at
/// its default.
fn run_logged(program: &str, file: &Path, dir: &Path) -> Result<(String, Vec<String>)> {
    let log = dir.join("document.log");
    let (output, code) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-c", program])
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, &log)
                .env_remove(SWITCH);
            command
        },
        None,
    )?;
    assert_eq!(
        code,
        0,
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    Ok((String::from_utf8(output.stdout)?, lines))
}

/// 3,000 `[N,N+1]` pairs collected on the machine (the recursive `def` routes the program there)
/// answer as jq does:
/// - when the collector must materialize (`as $x`, or piped into a `def` call), it switches to the
///   materialized document once, with at most 65 entries in the embed table (the memo switched
///   after the leaf before #8360, holding one entry per pair: 3,000);
/// - when the collector is followed by a chainable consumer (`| length`, `| .[k]`), #8408 keeps
///   the sequence lazy over the document without materializing or switching at all.
#[test]
fn collecting_every_container_of_an_array_switches_at_65_entries_8360() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("pairs.json");
    let pairs: Vec<String> = (0..3000).map(|i| format!("[{i},{}]", i + 1)).collect();
    std::fs::write(&file, format!("[{}]", pairs.join(",")))?;
    let def = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for (program, want) in [
        ("[.[]] as $x | ($x | length)", "3000\n"),
        ("[.[]] as $x | .[2999]", "[2999,3000]\n"),
        ("[.[] | .] as $x | $x[0]", "[0,1]\n"),
        ("[.[]] | d(0) | length", "3000\n"),
        (". as $x | [.[]] | d(0) | length", "3000\n"),
    ] {
        let (out, log) = run_logged(&format!("{def}{program}"), &file, dir.path())?;
        assert_eq!(out, want, "{program}");
        assert_eq!(
            log.iter().filter(|l| *l == "switched").count(),
            1,
            "{program}: {log:?}"
        );
        let entries: Vec<usize> = log
            .iter()
            .filter_map(|l| l.strip_prefix("entries=")?.parse().ok())
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "{program}: one entries= line at the switch: {log:?}"
        );
        assert!(
            entries[0] <= MOST_ENTRIES,
            "{program}: the table held {} entries at the switch: the memo registered one per \
             element again",
            entries[0]
        );
    }
    // #8408: chainable `[...]` collectors stay lazy over the document and never switch.
    for (program, want) in [
        ("[.[]] | length", "3000\n"),
        ("[.[]] | .[2999]", "[2999,3000]\n"),
        ("[.[] | .] | .[0]", "[0,1]\n"),
        (". as $x | [.[]] | length", "3000\n"),
    ] {
        let (out, log) = run_logged(&format!("{def}{program}"), &file, dir.path())?;
        assert_eq!(out, want, "{program}");
        assert_eq!(
            log.iter().filter(|l| *l == "switched").count(),
            0,
            "{program}: expected lazy chain without memo switch: {log:?}"
        );
    }
    Ok(())
}
