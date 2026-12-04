//! #8061: on macOS the binary maps a block of 8 MiB or more with pages of its own, which go back to
//! the system when it is freed (a few are kept for reuse), instead of into the system allocator's
//! cache of freed large blocks,
//! so a program that builds and drops a large array once per output no longer grows by one array
//! per output. Peak RSS is read from `/usr/bin/time -l`. The ceiling has room for a debug build;
//! without the allocator (`SUCCINCTLY_DEBUG_PLAIN_REALLOC=1`) the same run kept about 31 MB per
//! output, 250 MB and more at 8 outputs on an M4 Pro and an M5 Max.

#![cfg(target_os = "macos")]

use std::process::Command;

use anyhow::Result;

use crate::succinctly_bin;

/// `(stdout, peak RSS in MB)` of `succinctly jq -n <filter>` with `extra` set in its environment.
fn run(filter: &str, extra: &[(&str, &str)]) -> Result<(String, u64)> {
    let mut command = Command::new("/usr/bin/time");
    command
        .arg("-l")
        .arg(succinctly_bin())
        .args(["jq", "-n", filter])
        .env_remove("SUCCINCTLY_DEBUG_PLAIN_REALLOC");
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output()?;
    assert!(output.status.success(), "{filter}: {output:?}");
    let stderr = String::from_utf8(output.stderr)?;
    let bytes: u64 = stderr
        .lines()
        .find(|line| line.contains("maximum resident set size"))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("time -l reports the maximum resident set size");
    Ok((String::from_utf8(output.stdout)?, bytes >> 20))
}

#[test]
fn a_large_array_built_once_per_output_is_not_kept_8061() -> Result<()> {
    let filter = "range(8) | [range(1e6)] | length";
    let (stdout, peak) = run(filter, &[])?;
    assert_eq!(stdout, "1000000\n".repeat(8));
    assert!(peak < 160, "{filter}: peak RSS {peak} MB");
    Ok(())
}

/// The debug switch turns the allocator off for the run and changes no answer.
#[test]
fn the_plain_realloc_switch_changes_no_answer_8061() -> Result<()> {
    let filter = "[range(3) | [range(3e5)] | length] | add";
    let (wrapped, _) = run(filter, &[])?;
    let (plain, _) = run(filter, &[("SUCCINCTLY_DEBUG_PLAIN_REALLOC", "1")])?;
    assert_eq!(wrapped, "900000\n");
    assert_eq!(plain, wrapped);
    Ok(())
}
