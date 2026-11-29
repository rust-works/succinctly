//! #8085: with `SUCCINCTLY_CALL_MACHINE=1`, a fold over a generator the machine runs (a
//! recursive `def`) adds to its state in place, as jq 1.7.1's `f_plus` does, so the run is linear
//! in the state where it was quadratic: `reduce` and `foreach` over arrays, objects and strings,
//! an operand that is a call (`. + [$x | g]`), and a state a recursion hands down. Each row is checked against jq 1.7.1's
//! answer (captured from `/usr/bin/jq` with `jq -nc`), against the run with the switch off, and
//! against the decision log, so a row the machine declined cannot pass. The copy counts that pin
//! the in-place add are the lib tests' (`a_fold_over_a_machine_generator_adds_to_its_state_in_place_8085`).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// The generator the folds read, and a recursive identity that makes an operand a call.
const DEFS: &str = "def f: if . < 20000 then ., (. + 1 | f) else empty end; \
                    def g: if false then g else . end; ";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>`, with the switch on when
/// `on`. `decisions` holds the decision log's routing lines.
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

/// `filter` is taken by the machine and answers `want` (stdout, stderr, exit), and, when `off`,
/// answers it with the switch off too.
fn assert_taken(filter: &str, want: (&str, &str, i32), off: bool, dir: &Path) -> Result<()> {
    let (stdout, stderr, exit, decisions) = run(filter, true, dir)?;
    assert_eq!(decisions, "taken\n", "{filter}");
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), exit),
        want,
        "on: {filter}"
    );
    if !off {
        return Ok(());
    }
    let (stdout, stderr, exit, _) = run(filter, false, dir)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), exit),
        want,
        "off: {filter}"
    );
    Ok(())
}

/// `reduce`, `foreach` and a recursion over 20,000 steps, each adding to an array, an object or a
/// string, answer as jq does. The last field says whether the row is also checked with the switch
/// off: not for an operand that is a call, which the shipped route copies at every step too (seconds
/// at this size, minutes in a debug build), nor for a recursion 20,000 deep, which is past the
/// shipped route's native-stack floor.
#[test]
fn a_fold_over_a_machine_generator_answers_as_jq_8085() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (fold, want, off) in [
        (
            "reduce (0 | f) as $x ([]; . + [$x]) | [length, .[-1]]",
            "[20000,19999]\n",
            true,
        ),
        (
            "reduce (0 | f) as $x ([]; if $x % 3 == 0 then . + [$x] else . end) | [length, .[-1]]",
            "[6667,19998]\n",
            true,
        ),
        (
            r#"reduce (0 | f) as $x ({}; . + {($x | tostring): $x}) | [length, .["19999"]]"#,
            "[20000,19999]\n",
            true,
        ),
        (
            r#"reduce (0 | f) as $x (""; . + "ab") | length"#,
            "40000\n",
            true,
        ),
        (
            "reduce (0 | f) as $x (null; . + [$x]) | length",
            "20000\n",
            true,
        ),
        (
            "reduce (0 | f) as $x ([]; . + [$x | g]) | [length, .[-1]]",
            "[20000,19999]\n",
            false,
        ),
        (
            "[foreach (0 | f) as $x ([]; . + [$x]; length)] | [length, .[-1]]",
            "[20000,20000]\n",
            true,
        ),
        (
            "[foreach (0 | f) as $x ({}; . + {($x | tostring): 1}; length)] | add",
            "200010000\n",
            true,
        ),
        (
            "def b($n): if $n < 20000 then . + [$n] | b($n + 1) else . end; [] | b(0) | [length, .[-1]]",
            "[20000,19999]\n",
            false,
        ),
    ] {
        assert_taken(&format!("{DEFS}{fold}"), (want, "", 0), off, dir.path())?;
    }
    Ok(())
}

/// An add the machine runs in place keeps the generic add's answers: the outputs of a generator
/// operand in order, an input another output still holds left as it was, and an operand of another
/// kind raising jq's error after the outputs before it.
#[test]
fn an_in_place_add_answers_as_jq_8085() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let defs = "def a: if false then a else [.] end; def o: if false then o else {a: .} end; ";
    for (filter, want) in [
        (
            "[1 | a | . + ([2], [3], null, [])]",
            ("[[1,2],[1,3],[1],[1]]\n", "", 0),
        ),
        (
            "[1 | o | . + ({b: 2}, {a: 3}, {})]",
            ("[{\"a\":1,\"b\":2},{\"a\":3},{\"a\":1}]\n", "", 0),
        ),
        ("1 | a | [., (. + [2] | a)]", ("[[1],[[1,2]]]\n", "", 0)),
        (
            "[1 | a | try (. + ([2], 3, [4]) | a) catch .]",
            (
                "[[[1,2]],\"array ([1]) and number (3) cannot be added\"]\n",
                "",
                0,
            ),
        ),
        (
            "1 | o | . + [1]",
            (
                "",
                "jq: error (at <unknown>): object ({\"a\":1}) and array ([1]) cannot be added\n",
                5,
            ),
        ),
    ] {
        assert_taken(&format!("{defs}{filter}"), want, true, dir.path())?;
    }
    Ok(())
}
