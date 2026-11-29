//! #8060: the call machine counts a loop's rounds per segment, with `SUCCINCTLY_CALL_MACHINE=1`.
//!
//! The shipped tail loop follows a loop only through the stages it settles, and nests at any
//! other: the nested call starts a loop with a round count of its own. The machine kept one count
//! through every tail call, so it refused a loop the shipped route and jq 1.7.1 finish. A round
//! whose call crosses a stage now starts the machine's count again, and is charged a segment
//! against `MAX_LOOP_SEGMENTS`, which is `MAX_LOOP_ROUNDS`. Every jq answer here was captured
//! with `/usr/bin/jq -nc` (1.7.1); the refusals are succinctly's own (jq spins on an endless
//! loop). Each row is checked against the decision log, so a row the machine declined cannot pass.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>`, with the switch on when
/// `on`. `decisions` holds the decision log's routing lines (`taken`, `declined`).
fn run(filter: &str, on: bool, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-nc", filter]).env(LOG, &log);
            if on {
                command.env(SWITCH, "1");
            } else {
                command.env_remove(SWITCH);
            }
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

/// `filter` is taken by the machine and gives `(stdout, stderr, exit)`.
fn assert_machine(filter: &str, want: (&str, &str, i32), dir: &Path) -> Result<()> {
    let (stdout, stderr, exit, decisions) = run(filter, true, dir)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), exit),
        want,
        "on: {filter}"
    );
    assert_eq!(decisions, "taken\n", "{filter}");
    Ok(())
}

const REFUSED: &str = "jq: error (at <unknown>): f/0 exceeded maximum recursion depth\n";

/// The issue's repro: the shipped route nests at `(.?) as $x` and runs the rest of the loop,
/// 16,277,215 rounds, with a count of its own, as jq runs it. The machine refused it after
/// 2^24 rounds in all, and answers it now, as the shipped route does.
#[test]
fn a_loop_that_nests_on_the_shipped_route_answers_on_the_machine_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let filter = "def f: if . >= 17277216 then . elif . == 1000000 then (.?) as $x | ($x+1|f) \
                  else .+1|f end; 0|f";
    assert_machine(filter, ("17277216\n", "", 0), dir.path())?;
    let (stdout, stderr, exit, _) = run(filter, false, dir.path())?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), exit),
        ("17277216\n", "", 0),
        "off"
    );
    Ok(())
}

/// A tail loop that crosses no stage keeps the round cap and its wording, on the machine as on
/// the shipped route: exactly 2^24 rounds answer, and the round after them is refused.
#[test]
fn a_plain_tail_loop_keeps_the_round_cap_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (end, want) in [
        (16777216, ("16777216\n", "", 0)),
        (16777217, ("", REFUSED, 5)),
    ] {
        let filter = format!("def f: if . >= {end} then . else . + 1 | f end; 0 | f");
        assert_machine(&filter, want, dir.path())?;
        let (stdout, stderr, exit, _) = run(&filter, false, dir.path())?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), exit),
            want,
            "off: {filter}"
        );
    }
    Ok(())
}

/// A loop that crosses a stage at every round meets the segment cap where it met the round cap
/// before #8060: 2^24 segments answer and the next is refused. The shipped route nests at every
/// round and refuses past 6,666 of them, at its frame limit, and jq 1.7.1's stack grows with them
/// until it aborts with `cannot allocate memory`, past about 5.3 million rounds (macOS). A `$`
/// argument is a crossing too, as the shipped route nests at a call with arguments (jq aborts past
/// about 15.3 million rounds of that loop).
#[test]
fn a_loop_that_crosses_at_every_round_meets_the_segment_cap_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (end, want) in [
        (16777216, ("16777216\n", "", 0)),
        (16777217, ("", REFUSED, 5)),
    ] {
        let filter =
            format!("def f: if . >= {end} then . else (.?) as $x | ($x + 1 | f) end; 0 | f");
        assert_machine(&filter, want, dir.path())?;
    }
    for (end, want) in [
        (16777216, ("16777216\n", "", 0)),
        (
            16777217,
            (
                "",
                "jq: error (at <unknown>): f/1 exceeded maximum recursion depth\n",
                5,
            ),
        ),
    ] {
        let filter = format!("def f($n): if $n >= {end} then $n else f($n + 1) end; f(0)");
        assert_machine(&filter, want, dir.path())?;
    }
    Ok(())
}

/// A loop through a stage that never ends is still refused, at the segment cap, with the round
/// cap's wording, uncatchable, where jq spins.
#[test]
fn an_endless_loop_through_a_stage_is_still_refused_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for filter in [
        "def f: (.?) as $x | f; f",
        "def f: try . catch . | f; f",
        r#"[try (def f: (label $l | .) | f; f) catch "caught"]"#,
    ] {
        assert_machine(filter, ("", REFUSED, 5), dir.path())?;
    }
    Ok(())
}
