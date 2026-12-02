//! #8146: a fold whose update adds a computed operand to its state (`. + [$x | g]`,
//! `. + ([length] | r)`) adds in place on the shipped route, as jq 1.7.1's `f_plus` does, so
//! `reduce`, `foreach`, `until` and `while` are linear in the state where each step wrote the
//! state out and indexed it again. Each row is jq 1.7.1's answer (captured from `/usr/bin/jq -nc`), checked with
//! the call machine on (the default) and off (`SUCCINCTLY_CALL_MACHINE=0`, the shipped evaluators
//! alone). The 20,000-step rows took seconds per step-doubling before the fix (minutes in a debug
//! build); the bridge count that pins the fix is the lib tests'
//! (`a_fold_adding_a_computed_operand_is_not_bridged_8146`).

use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

/// `(stdout, stderr, exit)` of `succinctly jq -nc <filter>`, with `SUCCINCTLY_CALL_MACHINE` set to
/// `switch`, or unset for `None`.
fn run(filter: &str, switch: Option<&str>) -> Result<(String, String, i32)> {
    let (output, exit) = spawn_with_signal_retry(
        || {
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env_remove("SUCCINCTLY_CALL_MACHINE");
            if let Some(value) = switch {
                command.env("SUCCINCTLY_CALL_MACHINE", value);
            }
            command
        },
        None,
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
    ))
}

fn assert_rows(rows: &[(&str, &str, &str, i32)]) -> Result<()> {
    for &(filter, stdout, stderr, exit) in rows {
        for switch in [None, Some("0")] {
            let (out, err, code) = run(filter, switch)?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (stdout, stderr, exit),
                "{filter} (SUCCINCTLY_CALL_MACHINE={switch:?})"
            );
        }
    }
    Ok(())
}

/// The issue's three programs, and an object and a string state, at 20,000 steps.
#[test]
fn a_fold_adding_a_computed_operand_answers_as_jq_8146() -> Result<()> {
    assert_rows(&[
        (
            "def g: .; reduce range(20000) as $x ([]; . + [$x | g]) | [length, .[-1]]",
            "[20000,19999]\n",
            "",
            0,
        ),
        (
            "def f: if . < 20000 then ., (. + 1 | f) else empty end; def g: .; \
             reduce (0 | f) as $x ([]; . + [$x | g]) | [length, .[-1]]",
            "[20000,19999]\n",
            "",
            0,
        ),
        (
            "def r: .; [] | until(length >= 20000; . + ([length] | r)) | [length, .[-1]]",
            "[20000,19999]\n",
            "",
            0,
        ),
        (
            r#"def g: .; reduce range(20000) as $x ({}; . + {($x | tostring): ($x | g)}) | [length, .["19999"]]"#,
            "[20000,19999]\n",
            "",
            0,
        ),
        (
            r#"def g: .; reduce range(20000) as $x (""; . + ("ab" | g)) | length"#,
            "40000\n",
            "",
            0,
        ),
        (
            "def g: .; [foreach range(20000) as $x ([]; . + [$x | g]; length)] | [length, .[-1]]",
            "[20000,20000]\n",
            "",
            0,
        ),
    ])
}

/// The in-place add keeps the evaluator's answers: every output of a generator operand (the fold
/// keeps the last, `while` forks on each), an operand of another kind raising `+`'s error after the
/// outputs before it, an accumulator a variable or the input still holds left as it was, `limit`,
/// `path` and `foreach` around the fold, and the order of `debug`'s messages in a `foreach`.
#[test]
fn an_in_place_add_keeps_the_answers_8146() -> Result<()> {
    assert_rows(&[
        (
            "def r: .; [[] | while(length < 5; . + ([length] | r))]",
            "[[],[0],[0,1],[0,1,2],[0,1,2,3]]\n",
            "",
            0,
        ),
        (
            "def g: .; reduce range(3) as $x ([]; . + ([$x | g], [$x * 10]))",
            "[0,10,20]\n",
            "",
            0,
        ),
        (
            "def g: .; [1, 2] as $a | reduce range(3) as $x ($a; . + [$x | g]) | [$a, .]",
            "[[1,2],[1,2,0,1,2]]\n",
            "",
            0,
        ),
        (
            "def g: .; [1, 2] | . as $a | reduce range(3) as $x (.; . + [$x | g]) | [$a, .]",
            "[[1,2],[1,2,0,1,2]]\n",
            "",
            0,
        ),
        (
            "def g: .; [range(2)] as $s | reduce range(2) as $x ($s; . + [$x | g]) | [., $s]",
            "[[0,1,0,1],[0,1]]\n",
            "",
            0,
        ),
        (
            "def g: .; try (reduce range(3) as $x ([]; . + ([$x | g], 1))) catch .",
            "\"array ([]) and number (1) cannot be added\"\n",
            "",
            0,
        ),
        (
            "def g: .; [reduce range(3) as $x ([]; . + ([$x | g], 1, [9]))?]",
            "[]\n",
            "",
            0,
        ),
        (
            "def g: .; try (reduce range(3) as $x ([]; \
             . + ([$x | g] | if $x == 1 then error(\"boom\") else . end))) catch .",
            "\"boom\"\n",
            "",
            0,
        ),
        (
            "def g: .; reduce range(4) as $x ([]; . + ([$x | g] | select($x % 2 == 0)))",
            "null\n",
            "",
            0,
        ),
        (
            "def g: .; reduce range(3) as $x ([]; . + ($x | g | null))",
            "[]\n",
            "",
            0,
        ),
        (
            "def g: .; reduce range(3) as $x ({a: 1}; . + ({a: ($x | g)}, {b: $x}))",
            "{\"a\":1,\"b\":2}\n",
            "",
            0,
        ),
        (
            "def g: .; reduce range(2) as $x ([[0]]; . + [$x | g]) | .[0] += [1]",
            "[[0,1],0,1]\n",
            "",
            0,
        ),
        (
            "def g: .; [limit(2; foreach range(5) as $x ([]; . + [$x | g]))]",
            "[[0],[0,1]]\n",
            "",
            0,
        ),
        // `foreach` reads each answer as it comes (its EXTRACT runs per answer), so it takes only an
        // operand with one output: the effects of the operand and of EXTRACT keep jq's order.
        (
            "def g: .; [foreach range(3) as $x ([]; . + [$x | g | debug]; \"e\\($x)\" | debug)]",
            "[\"e0\",\"e1\",\"e2\"]\n",
            "[\"DEBUG:\",0]\n[\"DEBUG:\",\"e0\"]\n[\"DEBUG:\",1]\n[\"DEBUG:\",\"e1\"]\n[\"DEBUG:\",2]\n[\"DEBUG:\",\"e2\"]\n",
            0,
        ),
        (
            "def g: .; [limit(3; foreach range(3) as $x ([]; . + ([$x | g] | debug, [9]); \"e\" | debug))]",
            "[\"e\",\"e\",\"e\"]\n",
            "[\"DEBUG:\",[0]]\n[\"DEBUG:\",\"e\"]\n[\"DEBUG:\",\"e\"]\n[\"DEBUG:\",[1]]\n[\"DEBUG:\",\"e\"]\n",
            0,
        ),
        (
            "def g: .; [foreach range(3) as $x ({}; . + {($x | tostring): ($x | g)}, {z: 1}; length)]",
            "[1,1,2,1,2,1]\n",
            "",
            0,
        ),
        (
            "def g: .; path(reduce range(2) as $x (.; . + [$x | g]))",
            "",
            "jq: error (at <unknown>): Invalid path expression with result [0,1]\n",
            5,
        ),
    ])
}
