//! #7977 step 6: the call machine is on by default. Each row is a program the shipped evaluators
//! refuse, or answer at a cost jq does not have, that the machine now takes with the switch unset
//! and answers as jq 1.7.1 does: the repros of #7699, #7803 (with `-n` and over an owned input),
//! #7870, #7893 and #7928, the filtered generator leaves of #7787 (its `?//`, `tostream` and
//! `splits` leaves are forms the machine declines), and the programs whose shipped refusals other
//! tests pin with `SUCCINCTLY_CALL_MACHINE=0`: `i5379.rs` (whose looped `first` over `map` raises
//! jq's error by default), `i7460.rs`, and the `#1371`, `#2093`, `#2135` and `#3149` guard tests
//! of `jq_cli_tests.rs`. Every expected output was captured from `/usr/bin/jq` (1.7.1, macOS
//! arm64) with the same arguments and standard input.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `succinctly jq -c <program>` with the switch unset, over `stdin` (`None`: `-n`): its stdout,
/// stderr, exit status and the machine's routing decisions.
fn run_default(
    program: &str,
    stdin: Option<&str>,
    dir: &Path,
) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.arg("jq");
            if stdin.is_none() {
                command.arg("-n");
            }
            command
                .args(["-c", program])
                .env("LC_ALL", "C")
                .env_remove(SWITCH)
                .env(LOG, &log);
            command
        },
        stdin.map(str::as_bytes),
    )?;
    let decisions = std::fs::read_to_string(&log).unwrap_or_default();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        decisions,
    ))
}

/// The memoised Hofstadter Q of #7803, over `$n` from its input.
const HOFSTADTER_Q: &str = "def Q: def Q(n): n as $n | (if . == null then [1, 1, 1] else . end) \
     as $q | if $q[$n] != null then $q else $q | Q($n - 1) as $q1 | $q1 | Q($n - 2) as $q2 \
     | $q2 | Q($n - $q2[$n - 1]) as $q3 | $q3 | Q($n - $q3[$n - 2]) as $q4 \
     | ($q4[$n - $q4[$n - 1]] + $q4[$n - $q4[$n - 2]]) as $ans | $q4 | setpath([$n]; $ans) end; \
     . as $n | null | Q($n) | .[$n]; Q";

#[test]
fn the_machine_answers_by_default_as_jq_does_7977() -> Result<()> {
    let wrap_open = "if true then ".repeat(100);
    let wrap_close = " end".repeat(100);
    let chain = std::iter::repeat_n(".", 200)
        .collect::<Vec<_>>()
        .join(" | ");
    let rows: Vec<(String, Option<&str>, &str)> = vec![
        // #7699: a tree recursion piping two calls of itself.
        (
            "def f($n): if $n==0 then .+1 else f($n-1)|f($n-1) end; 0|f(16)".into(),
            None,
            "65536\n",
        ),
        // #7787: tree recursions over a filtered generator leaf, refused at depth 13 by the
        // shipped evaluators.
        (
            "def t($n): if $n <= 0 then (1, 2) | select(. == 1) else t($n-1) + t($n-1) end; \
             [0 | t(13)] | length"
                .into(),
            None,
            "1\n",
        ),
        (
            "def t($n): if $n <= 0 then [1] | .[] as $v | $v else t($n-1) + t($n-1) end; \
             [0 | t(13)] | length"
                .into(),
            None,
            "1\n",
        ),
        // #7870: a closure chain over a generator, 20,000 levels deep, and the chain that reads
        // its closure twice a level.
        (
            "def f(g; $n): if $n <= 0 then g else f(g + (1,3); $n - 1) end; \
             first(f((1,3); 20000))"
                .into(),
            None,
            "20001\n",
        ),
        (
            "def f(g; $n): if $n <= 0 then g else f((g | (1,3)) + g; $n - 1) end; \
             first(f((1,3); 16))"
                .into(),
            None,
            "17\n",
        ),
        // #7893: a recursion that emits after its recursive call, collected.
        (
            "def f: if . > 0 then (. - 1 | f), . else . end; [24000 | f] | length".into(),
            None,
            "24001\n",
        ),
        // #7928: a `try`/`catch` closure argument down a doubly recursive def.
        (
            "def f(g; $n): if $n > 0 then f(try (g + (1, error(\"x\"))) catch 0; $n - 1) \
             + f(g; $n - 1) else g end; first(f(null; 5) | select(. > 30))"
                .into(),
            None,
            "80\n",
        ),
        // #7803: the memoised Hofstadter Q, with `-n` and over an input, past the shipped
        // evaluators' native-stack floor.
        (format!("5000 | {HOFSTADTER_Q}"), None, "2423\n"),
        (HOFSTADTER_Q.into(), Some("5000"), "2423\n"),
        // `i5379.rs`'s calls that are not tail calls, which the shipped evaluators nest.
        (
            "def f: if . < 200000 then try (. + 1 | f) catch . else . end; 0 | f".into(),
            None,
            "200000\n",
        ),
        (
            "def f: if . < 200000 then (. + 1 | f)? else . end; 0 | f".into(),
            None,
            "200000\n",
        ),
        (
            "def f: label $out | if . < 200000 then . + 1 | f else . end; 0 | f".into(),
            None,
            "200000\n",
        ),
        (
            "def f($n): if $n > 0 then f($n - 1) else 0 end; f(200000)".into(),
            None,
            "0\n",
        ),
        (
            "def f: if (. < 200000 | (., empty)) then . + 1 | f else . end; 0 | f".into(),
            None,
            "200000\n",
        ),
        (
            "def f: if . < 200000 then (. + 1 | ., empty) | f else . end; 0 | f".into(),
            None,
            "200000\n",
        ),
        (
            "def f: if . < 200000 then [. + 1 | f] | .[0] else . end; 0 | f".into(),
            None,
            "200000\n",
        ),
        // The guard tests' programs (#2093, #2135, #3149).
        (
            format!(
                "def deep(m): if m == 0 then . else ({wrap_open}deep(m-1){wrap_close}) end; \
                 deep(1500)"
            ),
            Some("null"),
            "null\n",
        ),
        (
            format!("def deep(m): if m == 0 then . else ({chain} | deep(m-1)) end; deep(1500)"),
            Some("null"),
            "null\n",
        ),
        (
            "def d($n;$m;$k): if $n == 0 then 0 else d($n-1;$m;$k) end; d(19999;1;2)".into(),
            None,
            "0\n",
        ),
    ];
    let dir = tempfile::tempdir()?;
    for (program, stdin, want) in &rows {
        let (out, err, code, decisions) = run_default(program, *stdin, dir.path())?;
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

/// #1371's composed recursion through two bare-parameter `def`s, 22,000 levels in all: the
/// shipped evaluators refuse it at their native-stack floor (`jq_cli_tests.rs` pins that with the
/// machine off), and the machine answers it as jq does. A bare parameter is a closure read anew at
/// each level, so the run is quadratic in the depth, as in jq.
#[test]
fn composed_recursion_across_two_defs_answers_by_default_1371_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let program = "def d2(n): if n == 0 then 0 else 1 + d2(n-1) end; \
                   def d1(n): if n == 0 then d2(11000) else 1 + d1(n-1) end; \
                   d1(11000)";
    let (out, err, code, decisions) = run_default(program, Some("null"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("22000\n", "", 0));
    assert!(
        decisions.lines().any(|line| line == "taken"),
        "{decisions:?}"
    );
    Ok(())
}
