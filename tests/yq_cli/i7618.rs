//! #7618: yq's local zone is Go's `time.Local`, which reads `TZ` as the name of a zone file. A
//! POSIX string (`JST-9`, `<+09>-9`, `XYZ+3`) names no file, so it is UTC; `succinctly yq` read it
//! as libc does, which `succinctly jq` still does (jq calls libc).
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

#![cfg(unix)]

use std::process::Command;

use anyhow::Result;

const PROGRAM: &str =
    r#"1700000000 | from_unix | format_datetime("2006-01-02T15:04:05 MST -0700")"#;
const UTC: &str = "2023-11-14T22:13:20 UTC +0000\n";

fn run(tool: &str, args: &[&str], tz: &str) -> Result<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg(tool)
        .args(args)
        .env("TZ", tz)
        .env_remove("TZDIR")
        .output()?;
    anyhow::ensure!(output.status.success(), "{tool} failed under TZ={tz}");
    Ok(String::from_utf8(output.stdout)?)
}

#[test]
fn a_posix_tz_string_is_utc_in_yq_mode_7618() -> Result<()> {
    for tz in ["JST-9", "<+09>-9", "XYZ+3", "EST5EDT4", ":JST-9", "", "UTC"] {
        assert_eq!(run("yq", &["-n", PROGRAM], tz)?, UTC, "{tz}");
    }
    Ok(())
}

/// A name of a zone file is still that zone. Skipped on a machine with no zone files.
#[test]
fn a_zone_file_tz_is_still_read_in_yq_mode_7618() -> Result<()> {
    if !std::path::Path::new("/usr/share/zoneinfo/Asia/Tokyo").exists() {
        return Ok(());
    }
    for tz in ["Asia/Tokyo", ":Asia/Tokyo", "Asia//Tokyo"] {
        assert_eq!(
            run("yq", &["-n", PROGRAM], tz)?,
            "2023-11-15T07:13:20 JST +0900\n",
            "{tz}"
        );
    }
    Ok(())
}

#[test]
fn jq_mode_still_reads_a_posix_tz_string_7618() -> Result<()> {
    assert_eq!(
        run(
            "jq",
            &["-n", "-r", r#"1700000000 | strflocaltime("%H %Z")"#],
            "JST-9"
        )?,
        "07 JST\n"
    );
    Ok(())
}
