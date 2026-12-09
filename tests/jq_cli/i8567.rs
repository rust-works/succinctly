//! #8567: on macOS the call machine grows stacks and accumulators by `realloc` rather than
//! copy-growing into a second live block (#8064), touching one byte per hardware page of the
//! moved prefix only when `realloc` relocates the buffer.
//!
//! This restores single-copy peak memory on large accumulators while preserving #8064's tight
//! memory-limit refusal precision.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const MEMORY: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// `(stdout, stderr, exit, taken)` of `succinctly jq <args>`.
fn run(
    args: &[&str],
    input: Option<&[u8]>,
    memory: Option<&str>,
    dir: &Path,
) -> Result<(String, String, i32, bool)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.arg("jq").args(args);
            match memory {
                Some(bytes) => command.env(MEMORY, bytes),
                None => command.env_remove(MEMORY),
            };
            command.env(LOG, &log);
            command
        },
        input,
    )?;
    let decisions = std::fs::read_to_string(&log).unwrap_or_default();
    let mut lines = decisions
        .lines()
        .filter(|line| *line != "compiled")
        .peekable();
    let taken = lines.peek().is_some() && lines.all(|line| line == "taken");
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        taken,
    ))
}

/// Large accumulators built through the call machine answer accurately across multiple doublings.
#[test]
fn large_call_machine_accumulators_answer_correctly_8567() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (stdout, stderr, exit, taken) = run(
        &[
            "-nc",
            "[def f: if . < 1048577 then ., (. + 1 | f) else . end; 0 | f] | length",
        ],
        None,
        None,
        dir.path(),
    )?;
    assert_eq!((stdout.as_str(), exit), ("1048578\n", 0), "{stderr}");
    assert!(taken, "expected call machine route");

    // Array map through a recursive def, growing the accumulator across multiple doublings.
    let mut input = String::from("[");
    for i in 0..50_000 {
        if i > 0 {
            input.push(',');
        }
        input.push_str(&i.to_string());
    }
    input.push(']');
    let (stdout, stderr, exit, taken) = run(
        &[
            "-c",
            "def d($n): if $n <= 0 then . else d($n - 1) end; [.[] | d(0) + 1] | length",
        ],
        Some(input.as_bytes()),
        None,
        dir.path(),
    )?;
    assert_eq!((stdout.as_str(), exit), ("50000\n", 0), "{stderr}");
    assert!(taken, "expected call machine route");
    Ok(())
}

/// Parse `peak memory footprint` (in bytes) from `/usr/bin/time -l` stderr on macOS.
#[cfg(target_vendor = "apple")]
fn parse_macos_peak_footprint(stderr: &str) -> Option<u64> {
    stderr.lines().find_map(|line| {
        let trimmed = line.trim();
        let bytes = trimmed.strip_suffix("peak memory footprint")?.trim();
        bytes.parse::<u64>().ok()
    })
}

/// On macOS, growing a 2^20+ element accumulator uses `realloc` rather than keeping two blocks
/// live, so its peak footprint stays well below the ~98 MiB copy-grow peak (#8567), while a
/// runaway collector under a 256 MiB limit is still refused within 18 MiB of the limit (#8064).
#[cfg(target_vendor = "apple")]
#[test]
fn macos_realloc_avoids_copy_grow_peak_and_keeps_limit_precision_8567() -> Result<()> {
    // 1. 1,048,578-element accumulator: ~36 MiB footprint with realloc vs ~98 MiB with copy-grow.
    let out = Command::new("/usr/bin/time")
        .args([
            "-l",
            succinctly_bin(),
            "jq",
            "-nc",
            "[def f: if . < 1048577 then ., (. + 1 | f) else . end; 0 | f] | length",
        ])
        .env_remove(MEMORY)
        .output()?;
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stdout)?, "1048578\n");
    let stderr = String::from_utf8(out.stderr)?;
    let footprint = parse_macos_peak_footprint(&stderr)
        .unwrap_or_else(|| panic!("missing peak memory footprint in:\n{stderr}"));
    // 64 MiB ceiling leaves wide headroom over the ~36-42 MiB single-copy footprint while
    // catching any regression back to the ~98 MiB copy-grow peak.
    assert!(
        footprint < 64 << 20,
        "expected single-copy footprint < 64 MiB, got {:.1} MiB",
        footprint as f64 / (1024.0 * 1024.0)
    );

    // 2. Runaway collectors under a 256 MiB limit stay within 18 MiB overshoot.
    let limit_bytes: u64 = 256 << 20;
    let max_allowed: u64 = (256 + 18) << 20;
    for filter in [
        "[def f: {a: [range(100)]}, (.+1|f); 0|f] | length",
        "[def f: ., (. + 1 | f); 0 | f] | length",
        "def b: if . > 0 then (.-1|b), (.-1|b) else {a: .} end; [30 | b] | length",
    ] {
        let out = Command::new("/usr/bin/time")
            .args(["-l", succinctly_bin(), "jq", "-nc", filter])
            .env(MEMORY, limit_bytes.to_string())
            .output()?;
        let stderr = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(5), "{filter}: {stderr}");
        assert!(
            stderr.contains("memory limit exceeded"),
            "{filter}: expected memory limit refusal, got:\n{stderr}"
        );
        let footprint = parse_macos_peak_footprint(&stderr)
            .unwrap_or_else(|| panic!("{filter}: missing peak memory footprint in:\n{stderr}"));
        assert!(
            footprint <= max_allowed,
            "{filter}: footprint {:.1} MiB exceeded 256 + 18 MiB limit",
            footprint as f64 / (1024.0 * 1024.0)
        );
    }
    Ok(())
}
