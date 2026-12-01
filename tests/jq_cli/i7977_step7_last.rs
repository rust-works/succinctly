//! #7977 step 7: the call machine runs `last(f)` itself, where it declined every program holding
//! one, so such a program ran on the shipped evaluators, which refuse a deep tree recursion. It
//! follows jq 1.8.2's `last`, as `succinctly jq` does (#7518): jq 1.7.1's `reduce f as $item (null;
//! $item)` but for an `f` with no output, which answers nothing instead of `null`. Expected outputs
//! were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc`; a row whose `f` can have no
//! output was captured from jq 1.8.2 (`/opt/homebrew/bin/jq`), with 1.7.1's answer noted by it.
//! Each row is checked with the switch unset, against the decision log, and with it off.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>`, with the switch unset
/// (`off: false`) or `=0`. `decisions` holds the decision log's routing lines.
fn run(filter: &str, off: bool, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env("LC_ALL", "C")
                .env(LOG, &log);
            if off {
                command.env(SWITCH, "0");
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

/// The form's tree-recursion rows at D = 16, 65,536 leaves: `last` inside the recursion and
/// around it, over the filtered generator leaf of #7787. With the switch off the shipped
/// evaluators refuse both at their native-stack floor; the machine takes them and answers as jq
/// 1.7.1 does. Before step 7 the machine declined both, for their `last`, so the default refused
/// too.
#[test]
fn a_tree_recursion_through_last_answers_at_depth_16_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for program in [
        "def t($n): if $n <= 0 then (1, 2) | select(. == 1) \
         else (t($n-1) + t($n-1)) | last(., empty) end; 0 | t(16)",
        "def t($n): if $n <= 0 then (1, 2) | select(. == 1) \
         else t($n-1) + t($n-1) end; 0 | last(t(16))",
    ] {
        let (out, err, code, decisions) = run(program, false, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("65536\n", "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
        // Which definition the shipped floor names depends on where the native stack runs out,
        // which differs by platform (CI's x86_64 runner named none where the Mac names `t/1`),
        // so either refusal passes.
        let (out, err, code, _) = run(program, true, dir.path())?;
        assert_eq!((out.as_str(), code), ("", 5), "off: {program}");
        assert!(
            [
                "jq: error (at <unknown>): t/1 exceeded maximum recursion depth\n",
                "jq: error (at <unknown>): exceeded maximum recursion depth\n",
            ]
            .contains(&err.as_str()),
            "off: {program}: expected a recursion-depth refusal, got {err:?}"
        );
    }
    Ok(())
}

/// `last` inside and around a recursive definition: a closure argument, a label broken out of,
/// an error after an output, a `last` nested in a recursion's step, and an `f` with no output.
/// The machine takes each, and answers as the shipped evaluators do.
#[test]
fn last_inside_and_around_a_recursive_def_answers_as_jq_does_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rows: &[(&str, &str, &str, i32)] = &[
        (
            "def f($n): if $n <= 0 then (1, 2) else last(f($n - 1), . * 10) end; [0, 3 | f(3)]",
            "[0,30]\n",
            "",
            0,
        ),
        (
            "def f: if . < 5 then last(. + 1 | f, error(\"past\")) else . end; try (0 | f) catch .",
            "\"past\"\n",
            "",
            0,
        ),
        (
            "def f: if . < 5 then last(. + 1 | f, error(\"past\")) else . end; 0 | f",
            "",
            "jq: error (at <unknown>): past\n",
            5,
        ),
        (
            "def f(g; $n): if $n <= 0 then last(g) else f(g, $n; $n - 1) end; f(.; 4)",
            "1\n",
            "",
            0,
        ),
        (
            "def t($n): if $n <= 0 then 1, 2 else last(t($n - 1)) + last(t($n - 1), 0) end; [t(3)]",
            "[2]\n",
            "",
            0,
        ),
        (
            "def f($n): if $n <= 0 then . else last(range(3) | . + $n | f($n - 1)) end; 0 | f(4)",
            "3\n",
            "",
            0,
        ),
        (
            "def f($n): label $out | if $n <= 0 then 7 else last(f($n - 1), break $out) end; \
             [f(3)]",
            "[]\n",
            "",
            0,
        ),
        // jq 1.8.2; 1.7.1 answers `[null]` twice, and `[null,[0,[1,[2,4]]]]`.
        (
            "def f($n): if $n <= 0 then empty else last(f($n - 1)) end; [f(5)], [last(f(5))]",
            "[]\n[]\n",
            "",
            0,
        ),
        (
            "def f: if . > 3 then . else [last(range(.)), (. + 1 | f)] end; 0 | f",
            "[[0,[1,[2,4]]]]\n",
            "",
            0,
        ),
    ];
    for (program, want_out, want_err, want_code) in rows {
        let want = (*want_out, *want_err, *want_code);
        let (out, err, code, decisions) = run(program, false, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "{program}");
        assert_eq!(decisions, "taken\n", "{program}");
        let (out, err, code, _) = run(program, true, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "off: {program}");
    }
    Ok(())
}
