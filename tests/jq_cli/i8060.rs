//! #8060: the call machine counts a loop's rounds per segment.
//!
//! The shipped tail loop follows a loop only through the stages it settles, and nests at any
//! other: the nested call starts a loop with a round count of its own. The machine kept one count
//! through every tail call, so it refused a loop the shipped route and jq 1.7.1 finish. A round
//! whose call crosses a stage now starts the machine's count again, and is charged a segment
//! against `MAX_LOOP_SEGMENTS`, which is `MAX_LOOP_ROUNDS`. Every jq answer here was captured
//! with `/usr/bin/jq -nc` (1.7.1); the refusals are succinctly's own (jq spins on an endless
//! loop). Each row is checked against the decision log, so a row the machine declined cannot pass.
//!
//! The rows run at [`TEST_LOOP_ROUNDS`] (#8698): 2^17 rounds in a debug build, which takes seconds
//! where the shipped 2^24 took minutes, and 2^24 in a release build. Each loop's bounds are that
//! cap's multiples, so a row meets its boundary at either cap; the jq answers quoted below are those
//! at 2^24, and jq 1.7.1 gives the 2^17 ones too (`135168`, `131072`).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{
    at_test_loop_rounds, run_jq_shipped_at_rounds, spawn_with_signal_retry, succinctly_bin,
    TEST_LOOP_ROUNDS,
};

/// The round the nested loops below cross a stage at, `1048576` at the shipped cap: one count runs
/// to here, and the loop's own count starts there.
const CROSSING: usize = TEST_LOOP_ROUNDS / 16;

/// Where the nested loops below end, `17301504` at the shipped cap: past the cap in all, and within
/// it after [`CROSSING`] (`END - CROSSING` is the cap less a thirty-second of it).
const END: usize = TEST_LOOP_ROUNDS + TEST_LOOP_ROUNDS / 32;

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>`. `decisions` holds the
/// decision log's routing lines (`taken`, `declined`).
fn run(filter: &str, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            at_test_loop_rounds(command.args(["jq", "-nc", filter]).env(LOG, &log));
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
    let (stdout, stderr, exit, decisions) = run(filter, dir)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), exit),
        want,
        "on: {filter}"
    );
    assert_eq!(decisions, "taken\n", "{filter}");
    Ok(())
}

const REFUSED: &str = "jq: error (at <unknown>): f/0 exceeded maximum recursion depth\n";

/// The issue's repro (there with 17,277,216 and 1,000,000): the shipped route nests at `(.?) as $x`
/// and runs the rest of the loop with a count of its own, and prints [`END`], as jq does. The
/// machine refused it after the cap's rounds in all, and answers it now.
#[test]
fn a_loop_that_nests_on_the_shipped_route_answers_on_the_machine_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let filter = format!(
        "def f: if . >= {END} then . elif . == {CROSSING} then (.?) as $x | ($x+1|f) \
         else .+1|f end; 0|f"
    );
    assert_machine(&filter, (&format!("{END}\n"), "", 0), dir.path())
}

/// A stage of simple code that is too large for the shipped loop's question (`stage_settles`
/// gives up after 1,024 visits) is one that loop nests at, so the machine starts a segment there
/// too (#8060 review): with a sum of 601 terms as the crossing, jq and the shipped route print
/// [`END`], which the machine refused before the compiler bounded such a stage.
#[test]
fn a_stage_past_the_shipped_loops_budget_starts_a_segment_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let big = format!("(.{})", " + 0".repeat(600));
    for filter in [
        format!(
            "def f: if . >= {END} then . elif . == {CROSSING} then {big} | . + 1 | f \
             else . + 1 | f end; 0 | f"
        ),
        format!(
            "def f: if . >= {END} then . elif . == {CROSSING} then {big} as $x | $x + 1 | f \
             else . + 1 | f end; 0 | f"
        ),
    ] {
        assert_machine(&filter, (&format!("{END}\n"), "", 0), dir.path())?;
    }
    Ok(())
}

/// A tail loop that crosses no stage keeps the round cap and its wording on the machine:
/// exactly the cap's rounds answer, and the round after them is refused, as on the shipped route.
#[test]
fn a_plain_tail_loop_keeps_the_round_cap_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cap = TEST_LOOP_ROUNDS;
    let answered = format!("{cap}\n");
    for (end, want) in [
        (cap, (answered.as_str(), "", 0)),
        (cap + 1, ("", REFUSED, 5)),
    ] {
        let filter = format!("def f: if . >= {end} then . else . + 1 | f end; 0 | f");
        assert_machine(&filter, want, dir.path())?;
    }
    // The shipped evaluators' tail loop keeps the same cap (`run_jq_shipped`, the machine off).
    let (stdout, stderr, exit) = run_jq_shipped_at_rounds(
        &[
            "-nc",
            &format!(
                "def f: if . >= {} then . else . + 1 | f end; 0 | f",
                cap + 1
            ),
        ],
        None,
        Some(cap),
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), exit),
        ("", REFUSED, 5),
        "shipped"
    );
    Ok(())
}

/// A loop that crosses a stage at every round meets the segment cap where it met the round cap
/// before #8060: the cap's segments answer and the next is refused. The shipped route nests at
/// every round and refuses past 6,666 of them, at its frame limit, and jq 1.7.1's stack grows with
/// them until it aborts with `cannot allocate memory`, past about 5.3 million rounds (macOS).
#[test]
fn a_loop_that_crosses_at_every_round_meets_the_segment_cap_8060() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cap = TEST_LOOP_ROUNDS;
    let answered = format!("{cap}\n");
    for (end, want) in [
        (cap, (answered.as_str(), "", 0)),
        (cap + 1, ("", REFUSED, 5)),
    ] {
        let filter =
            format!("def f: if . >= {end} then . else (.?) as $x | ($x + 1 | f) end; 0 | f");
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
        r#"[try (def f: (label $l | .) | f; f) catch "caught"]"#,
    ] {
        assert_machine(filter, ("", REFUSED, 5), dir.path())?;
    }
    Ok(())
}
