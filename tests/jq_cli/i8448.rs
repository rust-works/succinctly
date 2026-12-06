//! #8448: the #8433 construct door answered `path(f)` and `getpath(P)` operands over a value whose
//! subtrees share storage, but declined wherever an operand raised, and a few neighbouring shapes
//! never reached it, so the value went to the re-index bridge, which wrote it out at its full size.
//! Over `reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])` each of these was killed at a 3 GB
//! cap where jq 1.7.1 answers at once:
//!
//! - an operand that raises (`[path(.[0].a)]`, `[getpath([0,"a"])]`), under `try` or `?` too, on
//!   every route: the door now carries the error out of the construction;
//! - a `?` in the path (`[path(.[0].a?)]`) behind a recursive `def`, where the call machine's own
//!   `jv_get` handed the whole array to the evaluator to build the error, and a `?` step after
//!   another path (`[path(.[0][1], .[0].a?)]`) on every route, whose step the path walk evaluated
//!   over the whole array;
//! - `limit(n; path(f))` and `first(path(f))`, which collected or bridged every path of `path(..)`.
//!
//! The rows run on every route [`super::i8310::check`] does, and again behind a path-mode binding
//! (`([1] | .[(null|.):2] = []) as $qq |`). Every expected answer was captured from `/usr/bin/jq`
//! (1.7.1, macOS arm64) with the same program and input.
//!
//! [`a_path_that_raises_or_stops_answers_at_depth_8448`] is the regression test: before this fix
//! its first row grew past 7 GB in a minute. So each of its runs is killed at [`DEPTH_LIMIT`] and
//! fails there, instead of running on until the runner's memory is gone (#8404's pattern).
//! [`a_path_that_raises_or_stops_reads_as_jq_8448`] shares nothing and already passed before the
//! fix: it is a fidelity guard on the answers the new doors give, not a test of the fix itself.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{anyhow, Result};

use super::i8310::{check, Row, D, LOG, NODES};
use crate::fifo_feed::output_within;
use crate::{run_jq_shipped_within, spawn_with_signal_retry, succinctly_bin};

/// A path-mode binding in front, which sends the program down the path-mode route. The bound is
/// computed: a literal one (`.[null:2]`) is folded into the slice and runs like the plain route
/// (#8475).
const P: &str = "([1] | .[(null|.):2] = []) as $qq | ";

/// Each row through [`check`], then on `succinctly jq` behind [`P`] (`-n` where the row has no
/// input).
fn check_all(rows: &[Row<'_>]) -> Result<()> {
    check(rows)?;
    for &(program, stdin, want_out, want_err, want_code) in rows {
        let form = format!("{P}{program}");
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(succinctly_bin());
                command.args(["jq", "-c"]);
                if stdin.is_empty() {
                    command.arg("-n");
                }
                command.arg(&form);
                command
            },
            (!stdin.is_empty()).then_some(stdin.as_bytes()),
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
                code
            ),
            (want_out, want_err, want_code),
            "{form}"
        );
    }
    Ok(())
}

/// How long one run of a row at depth may take before it is killed and the test fails. Each row
/// answers in well under a second in a debug build on a 7950X. Before the fix the first row grew
/// past 7 GB in the 60 s before a memory cap killed it, so the bound is kept to the time that
/// growth takes to pass a runner's memory. It is enforced while the child runs.
const DEPTH_LIMIT: Duration = Duration::from_secs(30);

/// `(stdout, stderr, exit)` of `succinctly jq -nc <program>`, killed at [`DEPTH_LIMIT`] (an error
/// then), with the call machine's decision log written to `log` when there is one.
fn run_within(program: &str, log: Option<&Path>) -> Result<(String, String, i32)> {
    let mut command = Command::new(succinctly_bin());
    command
        .args(["jq", "-nc", program])
        .env("LC_ALL", "C")
        .env_remove(NODES);
    if let Some(log) = log {
        let _ = std::fs::remove_file(log);
        command.env(LOG, log);
    }
    let output = output_within(&mut command, &[], DEPTH_LIMIT)?;
    let code = output
        .status
        .code()
        .ok_or_else(|| anyhow!("ended by a signal: {program}"))?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        code,
    ))
}

/// [`check_all`]'s routes for rows under `-n`, each run held to [`DEPTH_LIMIT`]: on the call
/// machine behind [`D`] (which it must take), on the plain CLI route, behind [`P`], and on the
/// shipped evaluators (`run_jq_shipped_within`, the machine off).
fn check_all_within(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("decisions.log");
    for &(program, stdin, want_out, want_err, want_code) in rows {
        assert!(stdin.is_empty(), "rows at depth read no input: {program}");
        let want = (want_out, want_err, want_code);
        let machine = format!("{D}{program}");
        let (out, err, code) = run_within(&machine, Some(&log))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            want,
            "machine: {program}"
        );
        let routes: String = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect();
        assert_eq!(routes, "taken\n", "machine: {program}");
        for (route, form) in [
            ("plain", program.to_string()),
            ("path mode", format!("{P}{program}")),
        ] {
            let (out, err, code) = run_within(&form, None)?;
            assert_eq!((out.as_str(), err.as_str(), code), want, "{route}: {form}");
        }
        let (out, err, code) = run_jq_shipped_within(&["-nc", &machine], None, DEPTH_LIMIT)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            want,
            "shipped: {machine}"
        );
    }
    Ok(())
}

/// The state every row at depth reads: a fold whose step shares its subtrees, so its text doubles
/// every step while its tree grows by two nodes.
const FOLD: &str = "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])";

/// jq's refusal of `.a` on the array every row's `.[0]` is.
const NOT_A: &str = "jq: error (at <unknown>): Cannot index array with string \"a\"\n";

/// The caught text of [`NOT_A`].
const CAUGHT: &str = "\"Cannot index array with string \\\"a\\\"\"";

/// The issue's three groups at N = 30 and their spellings: an operand that raises, alone, after
/// another, in an object, under `?` and under `try`; a `?` inside the path; and the first paths of
/// `path(..)`. Each run is killed at [`DEPTH_LIMIT`], so a regression fails there.
#[test]
fn a_path_that_raises_or_stops_answers_at_depth_8448() -> Result<()> {
    let caught_array = format!("[{CAUGHT}]\n");
    let caught_after = format!("[[0,1],{CAUGHT}]\n");
    let caught_value = format!("{CAUGHT}\n");
    let rows: Vec<(&str, &str, &str, i32)> = vec![
        // 1. An operand that raises.
        ("[path(.[0].a)]", "", NOT_A, 5),
        ("[try path(.[0].a) catch .]", caught_array.as_str(), "", 0),
        ("[getpath([0,\"a\"])]?", "", "", 0),
        ("[getpath([0,\"a\"])]", "", NOT_A, 5),
        (
            "try [getpath([0,\"a\"])] catch .",
            caught_value.as_str(),
            "",
            0,
        ),
        ("[path(.[0].a)]?", "", "", 0),
        ("try [path(.[0].a)] catch .", caught_value.as_str(), "", 0),
        ("{p: path(.[0].a)}", "", NOT_A, 5),
        ("{p: path(.[0].a)}?", "", "", 0),
        (
            "try {p: getpath([0,\"a\"])} catch .",
            caught_value.as_str(),
            "",
            0,
        ),
        ("[path(.[0].a), 5]", "", NOT_A, 5),
        ("[path(.[0][1], .[0].a)]", "", NOT_A, 5),
        ("[path(.[0][1]), path(.[0].a)]", "", NOT_A, 5),
        (
            "[try path(.[0][1], .[0].a) catch .]",
            caught_after.as_str(),
            "",
            0,
        ),
        (
            "[try getpath([0,\"a\"]) catch .]",
            caught_array.as_str(),
            "",
            0,
        ),
        ("[try path(.[0].a) catch \"c\", 5]", "[\"c\",5]\n", "", 0),
        ("[getpath([0,\"a\"])?]", "[]\n", "", 0),
        ("[path(.[0].a)?]", "[]\n", "", 0),
        ("[path(.[0][1], .[0].a)?]", "[[0,1]]\n", "", 0),
        ("[path(.[0].a)?, getpath([0,1])]", "[1]\n", "", 0),
        ("[path(.[0].a)] | length", "", NOT_A, 5),
        ("[getpath([0,\"a\"])]? | length", "", "", 0),
        // 2. A `?` inside the path.
        ("[path(.[0].a?)]", "[]\n", "", 0),
        ("[path(try .[0].a)]", "[]\n", "", 0),
        ("path(.[0].a?)", "", "", 0),
        ("[path(.[0][1], .[0].a?)]", "[[0,1]]\n", "", 0),
        ("[path(.[0].a?), 5]", "[5]\n", "", 0),
        ("{p: [path(.[0].a?)]}", "{\"p\":[]}\n", "", 0),
        // 3. The first paths of a generator, which stop it there.
        ("[limit(1; path(..))]", "[[]]\n", "", 0),
        ("[limit(2; path(..))]", "[[],[0]]\n", "", 0),
        ("[limit(3; path(..))]", "[[],[0],[0,0]]\n", "", 0),
        ("[limit(0; path(..))]", "[]\n", "", 0),
        ("[first(path(..))]", "[[]]\n", "", 0),
        ("first(path(..))", "[]\n", "", 0),
        ("limit(1; path(..))", "[]\n", "", 0),
        ("[first(path(.[0].a))]", "", NOT_A, 5),
        ("[limit(1; path(.[0][1], .[0].a))]", "[[0,1]]\n", "", 0),
        ("[limit(2; path(.[0][1], .[0].a))]", "", NOT_A, 5),
        (
            "[limit(-1; path(.[0][1], .[1][0]))]",
            "[[0,1],[1,0]]\n",
            "",
            0,
        ),
    ];
    let programs: Vec<String> = rows
        .iter()
        .map(|(tail, ..)| format!("{FOLD} | {tail}"))
        .collect();
    let rows: Vec<Row<'_>> = rows
        .iter()
        .zip(&programs)
        .map(|(&(_, out, err, code), program)| (program.as_str(), "", out, err, code))
        .collect();
    check_all_within(&rows)
}

/// A fidelity guard, not a regression test: this passed before the fix too. The same shapes over
/// standard input, where nothing is shared: an error before and after other
/// paths, its `?` and `try`, a `limit` count that is fractional, negative or zero (jq 1.7.1 takes
/// its ceiling, every output and none), and `first`/`limit` as the whole program.
#[test]
fn a_path_that_raises_or_stops_reads_as_jq_8448() -> Result<()> {
    const STDIN_NOT_A: &str = "jq: error (at <stdin>:0): Cannot index array with string \"a\"\n";
    const ROWS: &[(&str, &str, &str, &str, i32)] = &[
        ("[[1]]", "[path(.[0].a)]", "", STDIN_NOT_A, 5),
        (
            "[[1]]",
            "[try path(.[0][0], .[0].a) catch .]",
            "[[0,0],\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        ("[[1]]", "[getpath([0,\"a\"])]?", "", "", 0),
        (
            "[[1]]",
            "try {a: getpath([0,\"a\"]), b: 1} catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("[[1]]", "{a: 1, b: path(.[0].a)}", "", STDIN_NOT_A, 5),
        ("[1,[2]]", "[limit(2; path(..))]", "[[],[0]]\n", "", 0),
        ("[1,[2]]", "[limit(1.5; path(..))]", "[[],[0]]\n", "", 0),
        (
            "[1,[2]]",
            "[limit(-1; path(..))]",
            "[[],[0],[1],[1,0]]\n",
            "",
            0,
        ),
        ("[1,[2]]", "[limit(0; path(..))]", "[]\n", "", 0),
        ("[1,[2]]", "first(path(..))", "[]\n", "", 0),
        ("[1,[2]]", "limit(2; path(..))", "[]\n[0]\n", "", 0),
        (
            "[1,[2]]",
            "[first(path(.[1][0], .[0].a))]",
            "[[1,0]]\n",
            "",
            0,
        ),
        (
            "{\"a\":1}",
            "[first(path(.b.c))]",
            "[[\"b\",\"c\"]]\n",
            "",
            0,
        ),
        ("[[1]]", "[path(.[0][0], .[0].a?)]", "[[0,0]]\n", "", 0),
        ("[[1]]", "[path(.[0].a?), 5]", "[5]\n", "", 0),
        (
            "[[1]]",
            "[try getpath([0,\"a\"]) catch .]",
            "[\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        ("[[1]]", "[path(.[0].a)] | length", "", STDIN_NOT_A, 5),
        ("[[1]]", "[getpath([0,\"a\"])]? | length", "", "", 0),
        ("{\"a\":[1]}", "[path(.a.b)]?", "", "", 0),
        (
            "{\"a\":1}",
            "[.a, (try getpath([\"a\",\"x\"]) catch \"c\")]",
            "[1,\"c\"]\n",
            "",
            0,
        ),
        ("[[1]]", "[path(.[0].a), error(\"x\")]", "", STDIN_NOT_A, 5),
        (
            "[[1]]",
            "[try path(.[0].a) catch \"c\", path(.[0][0])]",
            "[\"c\",[0,0]]\n",
            "",
            0,
        ),
        ("[[1]]", "limit(1; path(.[0].a))", "", STDIN_NOT_A, 5),
        (
            "[[1]]",
            "[limit(1; path(.[0][0], .[0].a))]",
            "[[0,0]]\n",
            "",
            0,
        ),
        ("[[1]]", "{p: [path(.[0].a?)]}", "{\"p\":[]}\n", "", 0),
        (
            "\"s\"",
            "[path(.a)]",
            "",
            "jq: error (at <stdin>:0): Cannot index string with string \"a\"\n",
            5,
        ),
        (
            "null",
            "[path(.a.b), getpath([\"x\",0])]",
            "[[\"a\",\"b\"],null]\n",
            "",
            0,
        ),
    ];
    let rows: Vec<Row<'_>> = ROWS
        .iter()
        .map(|&(stdin, program, out, err, code)| (program, stdin, out, err, code))
        .collect();
    check_all(&rows)
}
