//! #8360: `[.[]]` over an array of containers is linear on the call machine. The leaf that copies
//! every element registered each one in the run's document memo, and the memo switched to the
//! materialized root past 64 registered subtrees only after the leaf returned. Every copy scanned
//! what was registered before it, so 40,000 pairs took 44G instructions (4x per doubling) and 33 s
//! in a debug build, where the shipped route takes 36M. The memo now switches when it
//! registers its 65th subtree. The expected answers were captured from `/usr/bin/jq` (1.7.1, macOS
//! arm64) with the same programs and input.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// `(stdout, document log lines, elapsed)` of `succinctly jq -c <program> <file>` with the call
/// machine at its default.
fn run_logged(
    program: &str,
    file: &Path,
    dir: &Path,
) -> Result<(String, Vec<String>, std::time::Duration)> {
    let log = dir.join("document.log");
    let start = std::time::Instant::now();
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
    let elapsed = start.elapsed();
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
    Ok((String::from_utf8(output.stdout)?, lines, elapsed))
}

/// 60,000 `[N,N+1]` pairs collected on the machine (the recursive `def` routes the program there)
/// answer as jq does, switching to the materialized document once, and in a time linear in the
/// pairs. The budget is a margin, not a benchmark: the fix answers in under a second in a debug
/// build, and the quadratic took 33 s over 40,000 pairs there (Apple M5 Max), over a minute at
/// 60,000, so a run under load still passes and a reintroduced quadratic still fails.
#[test]
fn collecting_every_container_of_an_array_is_linear_on_the_machine_8360() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("pairs.json");
    let pairs: Vec<String> = (0..60_000).map(|i| format!("[{i},{}]", i + 1)).collect();
    std::fs::write(&file, format!("[{}]", pairs.join(",")))?;
    let def = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for (program, want) in [
        ("[.[]] | length", "60000\n"),
        ("[.[]] | .[59999]", "[59999,60000]\n"),
        ("[.[] | .] | .[0]", "[0,1]\n"),
    ] {
        let (out, log, elapsed) = run_logged(&format!("{def}{program}"), &file, dir.path())?;
        assert_eq!(out, want, "{program}");
        assert_eq!(
            log.iter().filter(|l| *l == "switched").count(),
            1,
            "{program}: {log:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(15),
            "{program} over 60,000 pairs took {elapsed:?}: the copy is quadratic again"
        );
    }
    Ok(())
}
