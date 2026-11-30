//! #7977 step 7: the call machine runs `?//` (jq's `DESTRUCTURE_ALT`), so a recursive program
//! holding one is no longer routed to the shipped evaluators. A tree recursion over a `?//` leaf
//! or combination, which #7787 found refused with `exceeded maximum recursion depth` at about
//! 8,192 leaves (`SUCCINCTLY_CALL_MACHINE=0` still refuses these rows at depth 16), answers at
//! depth 16 as jq does, and an error raised after a recursive call returns still retries the
//! alternatives bound inside it, through `first`, `limit`, `label`, `try` and a fold. Every
//! expected output was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same arguments.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `succinctly jq -nc <program>` with the switch unset: its stdout, stderr, exit status and the
/// machine's routing decisions.
fn run_default(program: &str, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", program])
                .env("LC_ALL", "C")
                .env_remove(SWITCH)
                .env(LOG, &log);
            command
        },
        None,
    )?;
    let decisions = std::fs::read_to_string(&log).unwrap_or_default();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        decisions,
    ))
}

/// Assert each `(program, stdout)` row exits 0 with that output and nothing on stderr, on the
/// machine.
fn assert_taken(rows: &[(&str, &str)]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, want) in rows {
        let (out, err, code, decisions) = run_default(program, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want, "", 0),
            "{program}"
        );
        assert!(
            decisions.lines().any(|line| line == "taken"),
            "the machine did not take it ({decisions:?}): {program}"
        );
    }
    Ok(())
}

/// #7787's `?//` leaf and combiner, as tree recursions 65,536 leaves wide (depth 16).
#[test]
fn a_tree_recursion_over_a_destructure_alternative_answers_at_depth_16_7977() -> Result<()> {
    assert_taken(&[
        (
            "def t($n): if $n <= 0 then [1] as [$x] ?// $x | $x else t($n-1) + t($n-1) end; \
             [0 | t(16)] | length",
            "1\n",
        ),
        (
            "def t($n): if $n <= 0 then [1] as [$x] ?// $x | $x else t($n-1) + t($n-1) end; \
             0 | t(16)",
            "65536\n",
        ),
        (
            "def t($n): if $n <= 0 then 1 else t($n-1) as [$a] ?// $a | $a + t($n-1) end; \
             0 | t(16)",
            "65536\n",
        ),
        // The second alternative, after the first fails in its pattern at every leaf.
        (
            "def t($n): if $n <= 0 then 1 as [$x] ?// $x | $x else t($n-1) + t($n-1) end; \
             0 | t(16)",
            "65536\n",
        ),
        // The first alternative is retried at every leaf by an error its caller raises.
        (
            "def t($n): if $n <= 0 then ([1] as [$x] ?// $x | $x) | \
             if type == \"number\" then error(\"n\") else .[0] end \
             else t($n-1) + t($n-1) end; 0 | t(16)",
            "65536\n",
        ),
    ])
}

/// An error raised after the recursive call returns retries the `?//` bound inside it, through
/// the consumers #7787 lists (`first`, `limit`, `label`, `try`) and a fold's update; the last
/// alternative's error propagates.
#[test]
fn an_error_after_the_call_retries_the_alternatives_inside_it_7977() -> Result<()> {
    assert_taken(&[
        (
            "def f($n): if $n > 0 then f($n - 1) else first([1] as [$a] ?// $a | $a) end; \
             f(3) | if . == 1 then error(\"e\") else . end",
            "[1]\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else limit(1; [1] as [$a] ?// $a | $a) end; \
             [f(3)]",
            "[1,[1]]\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else label $l | ([1] as [$a] ?// $a | $a) end; \
             f(3) | if . == 1 then error(\"e\") else . end",
            "[1]\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else try ([1] as [$a] ?// $a | $a) end; \
             f(3) | if . == 1 then error(\"e\") else . end",
            "[1]\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else [[3]] | .[] as [$a] ?// $b | {$a, $b} end; \
             f(2) | if .a != null then error(\"a\") else . end",
            "{\"a\":null,\"b\":[3]}\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else reduce ([1], [[2]]) as [$a] ?// $a \
             (0; if $a == 1 then error(\"x\") else [., $a] end) end; f(2)",
            "[[null,[1]],[2]]\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else \
             [foreach ([1], [3]) as [$a] ?// $a (5; . + 1; if $a == 1 then error(\"x\") else [., $a] end)] \
             end; f(2)",
            "[[7,[1]],[8,3]]\n",
        ),
    ])?;
    let dir = tempfile::tempdir()?;
    let (out, err, code, decisions) = run_default(
        "def f($n): if $n > 0 then f($n - 1) else [1] as [$a] ?// $a | $a end; \
         f(2) | error(\"z\")",
        dir.path(),
    )?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("", "jq: error (at <unknown>): z\n", 5)
    );
    assert!(
        decisions.lines().any(|line| line == "taken"),
        "{decisions:?}"
    );
    Ok(())
}
