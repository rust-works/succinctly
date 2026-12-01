//! #8241: the call machine charges the arrays a path-tracking program collects, past the 64th
//! entry of each, so a path walk with no end under a collector is refused at about 2.2 GB, where
//! the shipped `recurse` refuses it, rather than at the memory limit (half of physical memory).
//! `SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES` lowers the bound here, and
//! `SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT` raises the memory limit out of reach, so each
//! refusal below is the new bound's and costs a few megabytes. Expected answers were captured
//! from `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc`; jq runs each walk with no end until its
//! allocation fails.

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

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>` on the machine, with the
/// collected bound at `collected` entries (`None`: the shipped one) and a memory limit of 1 TiB.
fn run(filter: &str, collected: Option<&str>, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env("LC_ALL", "C")
                .env(LOG, &log)
                .env(MEMORY_LIMIT, (1_u64 << 40).to_string())
                .env_remove(SWITCH);
            match collected {
                Some(entries) => command.env(COLLECTED, entries),
                None => command.env_remove(COLLECTED),
            };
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

/// The issue's three walks and a `def` of the program's own are refused with the memory bound's
/// wording and exit status, before any output.
#[test]
fn a_collected_path_walk_with_no_end_is_refused_by_the_collected_bound_8241() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for program in [
        r#"[path(recurse(.["x"]))] | length"#,
        "[path(recurse(.[1:]))] | length",
        "def g(f): f; [path(g(recurse(.b)))] | length",
        "def w: ., (.x | w); [path(w)] | length",
    ] {
        let program = format!("{R}{program}");
        let (out, err, code, decisions) = run(&program, Some("10000"), dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("", "jq: error (at <unknown>): memory limit exceeded\n", 5),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    Ok(())
}

/// A finite walk answers as jq does while its collector's charge is within the bound, and is
/// refused one entry below it: `[paths(r | true)]` of a chain 200 levels deep holds paths of 1 to
/// 200 keys, charged 1 + 2 + ... + 136 = 9316 entries. A walk whose paths are 64 keys or shorter
/// is charged nothing. The closure calls a `def`, so `paths` runs on the machine: a bare
/// `[paths]` is one native leaf since #8248, which the existing evaluator builds outside this
/// bound, as `SUCCINCTLY_CALL_MACHINE=0` does.
#[test]
fn the_collected_bound_falls_where_the_charge_says_8241() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let deep = format!("{R}reduce range(200) as $i (null; {{x: .}}) | [paths(r | true)] | length");
    let (out, err, code, decisions) = run(&deep, Some("9316"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("200\n", "", 0));
    assert_eq!(decisions, "taken\n");
    let (out, err, code, _) = run(&deep, Some("9315"), dir.path())?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("", "jq: error (at <unknown>): memory limit exceeded\n", 5)
    );
    let shallow =
        format!("{R}reduce range(64) as $i (null; {{x: .}}) | [paths(r | true)] | length");
    let (out, err, code, _) = run(&shallow, Some("0"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("64\n", "", 0));
    // The shipped bound answers both.
    let (out, err, code, _) = run(&deep, None, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("200\n", "", 0));
    Ok(())
}

/// A collector an error, a `?` or a `break` leaves gives its charge back, so a loop of them holds
/// one collection's charge, not the sum: each array of 100 entries is charged 36 against a bound
/// of 50, where two charges held at once would be refused. Each row answers as jq 1.7.1 does
/// (and `SUCCINCTLY_CALL_MACHINE=0`); the review of PR #8260 found each refused before the fix.
#[test]
fn a_collector_left_by_an_error_or_a_break_gives_its_charge_back_8241() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Code that tracks paths, where collectors are charged: `paths` with a closure that calls a
    // `def` runs on the machine (a bare `[paths]` is one native leaf since #8248).
    const P: &str = "[paths(r | true)] as $p | ";
    for (program, want) in [
        (
            r#"[range(700) | try ([([range(100)] | r), error("x")]) catch 0] | length"#,
            "700\n",
        ),
        (
            r#"[range(300) | [range(4) as $i | [range(100)] | if $i == 1 then error("bad") else r end]?] | length"#,
            "0\n",
        ),
        (
            "[range(700) | label $f | [([range(100)] | r), break $f]] | length",
            "0\n",
        ),
        (
            r#"([range(400) | try ([([range(100)] | r), error("x")]) catch 0] | length), ([range(400) | try ([([range(100)] | r), error("x")]) catch 0] | length)"#,
            "400\n400\n",
        ),
    ] {
        let program = format!("{R}{P}{program}");
        let (out, err, code, decisions) = run(&program, Some("50"), dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    Ok(())
}

/// A `?`, a `try` or a label around the walk inside the collector does not hide it from the bound
/// (the review of PR #8260 found each grew past 3 GB, where `SUCCINCTLY_CALL_MACHINE=0` refuses it
/// at its `recurse` node cap). And 20,000 collectors open at once, each charged one array, answer
/// as jq 1.7.1 does (`2`): the bookkeeping is O(1) per collector.
#[test]
fn a_walk_under_a_try_or_a_label_is_charged_8241() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for program in [
        "[path(recurse(.x))?] | length",
        "[try path(recurse(.x)) catch 0] | length",
        "[label $f | path(recurse(.x))] | length",
        "def w: ., (.x | w); [label $g | path(w)] | length",
    ] {
        let program = format!("{R}{program}");
        let (out, err, code, decisions) = run(&program, Some("10000"), dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("", "jq: error (at <unknown>): memory limit exceeded\n", 5),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    let program = format!(
        "{R}[path(r)] as $p | def w: if . == 0 then 0 else [[range(65)], (. - 1 | w)] | length end; \
         20000 | w"
    );
    let (out, err, code, _) = run(&program, None, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("2\n", "", 0));
    Ok(())
}

/// A value of the override that is not a number is warned about, and the shipped bound applies.
#[test]
fn a_collected_bound_that_is_not_a_number_is_warned_about_8241() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (out, err, code, _) = run(&format!("{R}[paths] | length"), Some("lots"), dir.path())?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (
            "0\n",
            "succinctly: warning: SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES=lots is not a \
             number; the shipped bound applies\n",
            0
        )
    );
    Ok(())
}
