//! #8269: the call machine charges the paths a walk has output that the program still holds, past
//! the 64th key of each path, read from samples `path(f)` takes as it makes them, so a walk with no
//! end is refused however it holds them: a fork point inside the collector's body, a wrapper, a
//! variable, `limit` or a `reduce` state, none of which #8241's collector charge sees. A walk past
//! the bound that holds none of its paths answers as jq 1.7.1 does, whatever else it holds.
//! `SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES` lowers the bound here, and
//! `SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT` sets the memory limit at 2 GiB, so each refusal
//! below is the bound's and costs a few megabytes, and a regression is refused at 2 GiB rather
//! than filling the machine (the unit tests in `src/jq/path_mode/vm/tests.rs` tell the two
//! refusals apart). Expected answers were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with
//! `-nc`; jq runs each walk with no end until its allocation fails.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const COLLECTED: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES";
const MEMORY_LIMIT: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// A recursive `def`, so that the machine takes each program.
const R: &str = "def r: if false then r else . end; ";

/// A chain of `{x: ...}` 200 levels deep, and the walk down it: 200 paths of 0 to 199 keys,
/// 1 + 2 + ... + 135 = 9180 keys past the 64th of each.
const CHAIN: &str = "reduce range(200) as $i (null; {x: .})";
const WALK: &str = "path(recurse(.x; . != null))";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>` on the machine, with the
/// collected bound at `collected` entries and a memory limit of 2 GiB.
fn run(filter: &str, collected: &str, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env("LC_ALL", "C")
                .env(LOG, &log)
                .env(MEMORY_LIMIT, (2_u64 << 30).to_string())
                .env(COLLECTED, collected)
                .env_remove(SWITCH);
            command
        },
        None,
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    ))
}

/// The issue's shapes, each a walk with no end that #8241's collector charge did not see, grew to
/// the memory limit (half the physical memory by default): each is now refused with
/// the memory bound's wording and exit status, before any output, and a `try` around it does not
/// catch the refusal.
#[test]
fn a_path_walk_with_no_end_is_refused_however_it_is_held_8269() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for walk in [
        r#"[path(recurse(.["x"])) | first(.)]"#,
        r#"[path(recurse(.["x"])) | (r, 1)]"#,
        r#"[path(recurse(.["x"])) | first(r)]"#,
        r#"[path(recurse(.["x"])) | limit(1; r)]"#,
        r#"[path(recurse(.["x"])) | label $l | (r, break $l)]"#,
        r#"[path(recurse(.["x"])) | try (r, error("e")) catch empty]"#,
        r#"[path(recurse(.["x"])) | [.]]"#,
        "def w: ., (.x | w); [path(w) as $p | $p]",
        "def w: ., (.x | w); [limit(100000; path(w))]",
        "def w: ., (.x | w); reduce path(w) as $p ([]; . + [$p])",
    ] {
        for program in [
            format!("{R}{walk} | length"),
            format!(r#"{R}try ({walk} | length) catch "caught""#),
        ] {
            let (out, err, code, decisions) = run(&program, "10000", dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                ("", "jq: error (at <unknown>): memory limit exceeded\n", 5),
                "{program}"
            );
            assert_eq!(decisions, "taken\n", "{program}");
        }
    }
    Ok(())
}

/// The same shapes over a finite walk answer as jq 1.7.1 does while the walk's keys past the
/// 64th of each path (9180 for the chain's 200 paths) are within the bound.
#[test]
fn a_finite_walk_held_any_way_answers_as_jq_within_the_bound_8269() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, want) in [
        (format!("{CHAIN} | [{WALK} | first(.)] | length"), "200\n"),
        (format!("{CHAIN} | [{WALK} | (r, 1)] | length"), "400\n"),
        (format!("{CHAIN} | [{WALK} | first(r)] | length"), "200\n"),
        (
            format!("{CHAIN} | [{WALK} | limit(1; r)] | length"),
            "200\n",
        ),
        (
            format!("{CHAIN} | [{WALK} | label $l | (r, break $l)] | length"),
            "200\n",
        ),
        (
            format!(r#"{CHAIN} | [{WALK} | try (r, error("e")) catch empty] | length"#),
            "200\n",
        ),
        (format!("{CHAIN} | [{WALK} | [.]] | length"), "200\n"),
        (
            format!("{CHAIN} | [{WALK} | tostring] | map(length) | add"),
            "79801\n",
        ),
        (format!("{CHAIN} | [{WALK}[]] | length"), "19900\n"),
        (
            format!(
                "def w: if . == null then empty else ., (.x | w) end; \
                 {CHAIN} | [path(w) as $p | $p] | length"
            ),
            "200\n",
        ),
        (
            "def w: ., (.x | w); [limit(200; path(w))] | map(length) | add".to_string(),
            "19900\n",
        ),
        (
            "def w: ., (.x | w); reduce limit(200; path(w)) as $p ([]; . + [$p]) | \
             map(length) | add"
                .to_string(),
            "19900\n",
        ),
    ] {
        let program = format!("{R}{program}");
        let (out, err, code, decisions) = run(&program, "9180", dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    Ok(())
}

/// A walk whose paths come to many times the bound but that holds none of them answers as jq
/// 1.7.1 does, whatever else it holds: its 5000 paths come to 4935 * 4936 / 2 keys past the 64th,
/// about 11 times a bound of 2^20, and its 600 paths 535 * 536 / 2, about 1.4 times a bound of
/// 100,000, while it holds a string of 5 KB and up for each (which a gate on the process's growth
/// refused, found in review of PR #8290). Holding the same paths, wrapped, it is refused.
#[test]
fn a_walk_past_the_bound_that_holds_nothing_answers_as_jq_8269() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bound = (1_u64 << 20).to_string();
    for (program, want) in [
        (
            "def w: ., (.x | w); [limit(5000; path(w)) | length] | add",
            "12497500\n",
        ),
        (
            "def w: ., (.x | w); [limit(5000; path(w)) | tostring | length] | add",
            "49995001\n",
        ),
    ] {
        let program = format!("{R}{program}");
        let (out, err, code, decisions) = run(&program, &bound, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    {
        let program = format!(
            r#"{R}def w: ., (.x | w); [limit(600; path(w)) | "y" * (5000 + length)] | length"#
        );
        let (out, err, code, decisions) = run(&program, "100000", dir.path())?;
        let want = "600\n";
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    let program = format!("{R}def w: ., (.x | w); [limit(5000; path(w)) | [.]] | length");
    let (out, err, code, _) = run(&program, &bound, dir.path())?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("", "jq: error (at <unknown>): memory limit exceeded\n", 5)
    );
    Ok(())
}
