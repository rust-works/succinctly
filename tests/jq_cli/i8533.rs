//! #8533: a shared value (DAG built by `reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])`,
//! 2^30 nodes spelled out) must not be written out at 2^N when the stage reading it holds
//! `label`/`break`, `input`/`inputs`, or `leaf_paths`.
//!
//! Every jq row was captured from `/usr/bin/jq` (1.7.1-apple, macOS arm64); `leaf_paths` is a
//! succinctly extension (removed in jq 1.7).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use crate::succinctly_bin;

const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";
const BUDGET: &str = "SUCCINCTLY_DEBUG_BRIDGE_TEXT_BUDGET";

/// The issue's N=30 fold: ~31 held nodes, 2^30 nodes spelled out. Writing it out as text OOMs.
const DAG30: &str = "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])";

/// Depth-3 DAG (>4x sharing ratio) for budget-0 tests.
const DAG3: &str = "reduce range(3) as $i (0; [., 1] | [.[0:2], .[0:1]])";

/// Generous enough for a debug build to answer each N=30 row in milliseconds, and far too short
/// for an exponential write-out.
const DEADLINE: Duration = Duration::from_secs(30);

/// Run `succinctly jq <flags...> <program>` with optional `stdin` and return
/// `(stdout, stderr, exit_code, shared_run_count)`.
fn run(
    flags: &[&str],
    program: &str,
    stdin: Option<&str>,
    dir: &Path,
) -> Result<(String, String, i32, usize)> {
    run_with_budget(flags, program, stdin, None, dir)
}

fn run_with_budget(
    flags: &[&str],
    program: &str,
    stdin: Option<&str>,
    budget: Option<&str>,
    dir: &Path,
) -> Result<(String, String, i32, usize)> {
    let log = dir.join("documents.log");
    let out = dir.join("stdout");
    let err = dir.join("stderr");
    let _ = std::fs::remove_file(&log);
    let input = match stdin {
        Some(text) => {
            let path = dir.join("stdin");
            std::fs::write(&path, text)?;
            Stdio::from(std::fs::File::open(path)?)
        }
        None => Stdio::null(),
    };
    let mut command = Command::new(succinctly_bin());
    command
        .arg("jq")
        .args(flags)
        .arg(program)
        .env("LC_ALL", "C")
        .env(DOCUMENT_LOG, &log)
        .stdin(input)
        .stdout(std::fs::File::create(&out)?)
        .stderr(std::fs::File::create(&err)?);
    if let Some(budget) = budget {
        command.env(BUDGET, budget);
    }
    let mut child = command.spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{program}: still running after {DEADLINE:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let Some(exit) = status.code() else {
        bail!("{program}: ended by a signal ({status:?})");
    };
    let shared = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "shared")
        .count();
    Ok((
        String::from_utf8(std::fs::read(&out)?)?,
        String::from_utf8(std::fs::read(&err)?)?,
        exit,
        shared,
    ))
}

#[test]
fn shared_value_label_break_at_n30_8533() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cases = [
        // Issue #8533 row 1: since #8514 `Element::As` answers `(. as $x | 1)` off the owned tree
        // with no bridge or shared run; the `. as $x | $x | 1` rows below still exercise the
        // shared-value call-machine `label`/`break` path.
        (
            format!("{DAG30} | label $out | (. as $x | 1), break $out"),
            "1\n",
            "",
            0,
            false,
        ),
        (
            format!("{DAG30} | label $out | (. as $x | $x | 1), break $out"),
            "1\n",
            "",
            0,
            true,
        ),
        // Inner `label`/`break` skips trailing comma arm.
        (
            format!("{DAG30} | label $out | (. as $x | $x | 1), break $out, 2"),
            "1\n",
            "",
            0,
            true,
        ),
        // Outer `label $out` enclosing the fold; `break $out` inside the bridge stage unwinds
        // out of the shared-value run and stops the outer `, 2`.
        (
            format!("label $out | ({DAG30} | (. as $x | $x | 1), break $out), 2"),
            "1\n",
            "",
            0,
            true,
        ),
        // Nested outer labels: breaking to `$a` skips both `2` and `3`, while breaking to `$b`
        // stops `$b` (skipping `2`) and still yields `3`.
        (
            format!("label $a | (label $b | ({DAG30} | (. as $x | $x | 1), break $a), 2), 3"),
            "1\n",
            "",
            0,
            true,
        ),
        (
            format!("label $a | (label $b | ({DAG30} | (. as $x | $x | 1), break $b), 2), 3"),
            "1\n3\n",
            "",
            0,
            true,
        ),
        // Outer `label $out` + inner `label $in` in the same bridge stage: no id collision.
        (
            format!(
                "label $out | {DAG30} | (. as $x | $x | 1), (label $in | 2, break $in, 3), 4, break $out, 5"
            ),
            "1\n2\n4\n",
            "",
            0,
            true,
        ),
        // `try ... catch` + `break` with handlers that ignore `.` (and `?` / `catch empty`).
        (
            format!(
                "label $out | {DAG30} | (try ((. as $x | $x | 1), break $out) catch \"caught\"), 2"
            ),
            "1\n\"caught\"\n2\n",
            "",
            0,
            true,
        ),
        (
            format!(
                "label $out | {DAG30} | (try ((. as $x | $x | 1), break $out) catch empty), 2"
            ),
            "1\n2\n",
            "",
            0,
            true,
        ),
        (
            format!("label $out | {DAG30} | ((. as $x | $x | 1), break $out)?, 2"),
            "1\n2\n",
            "",
            0,
            true,
        ),
        // `try ... catch .` observes label values so the whole program routes to the path-mode
        // interpreter (never hits the bridge, still O(N) at N=30).
        (
            format!("label $out | {DAG30} | (try ((. as $x | 1), break $out) catch .), 2"),
            "1\n{\"__jq\":0}\n2\n",
            "",
            0,
            false,
        ),
        // `first` and `limit` wrapping `label`/`break` over a shared value.
        (
            format!("first({DAG30} | label $out | (. as $x | $x | 1), 2, break $out)"),
            "1\n",
            "",
            0,
            true,
        ),
        (
            format!("limit(2; {DAG30} | label $out | (. as $x | $x | 1), 2, 3, break $out)"),
            "1\n2\n",
            "",
            0,
            true,
        ),
        // Outer break inside a local `def` alongside another outer break in `main` (`resolve_all`
        // collects both labels so the stage compiles and runs shared, #8533).
        (
            format!(
                "label $a | (label $b | ({DAG30} | . as $x | $x | (def f: break $a; f, break $b)), 88), 99"
            ),
            "",
            "",
            0,
            true,
        ),
        // Duplicate breaks to the same outer label inside one shared-value stage.
        (
            format!(
                "label $out | ({DAG30} | if . == 0 then break $out else (. as $x | $x | 1), break $out end), 99"
            ),
            "1\n",
            "",
            0,
            true,
        ),
        // `reduce paths` with an early `break` streams via `PathWalk` without expanding 2^30.
        (
            format!("{DAG30} | label $out | reduce paths as $p (0; break $out)"),
            "",
            "",
            0,
            true,
        ),
    ];

    for (program, stdout, stderr, exit, expect_shared) in cases {
        let (out, err, code, shared) = run(&["-c"], &program, Some("1\n"), dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (stdout, stderr, exit),
            "{program}"
        );
        assert_eq!(shared > 0, expect_shared, "{program}: {shared} shared runs");
    }

    // `reduce paths(f)` whose update breaks early must not eagerly evaluate `f` on later elements
    // (verified against jq 1.7.1: empty stdout, exit 0, never raising `"boom"`).
    let early_reduce = format!(
        r#"{DAG3} | . as $x | [1, 2] | label $out | reduce paths(if . == 2 then error("boom") else true end) as $p (0; break $out)"#
    );
    let (out, err, code, _) =
        run_with_budget(&["-c"], &early_reduce, Some("1\n"), Some("0"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("", "", 0));
    Ok(())
}

#[test]
fn shared_value_input_and_inputs_at_n30_8533() -> Result<()> {
    type InputCase<'a> = (&'a [&'a str], String, &'a str, &'a str, &'a str, i32);
    let dir = tempfile::tempdir()?;
    let cases: &[InputCase<'_>] = &[
        // Issue #8533 row 2: `input` at EOF raises jq's `break` error at once.
        (
            &["-c"],
            format!("{DAG30} | . as $x | [1, input]"),
            "1\n",
            "",
            "jq: error (at <stdin>:1): break\n",
            5,
        ),
        // `input` succeeding with a second document on stdin.
        (
            &["-c"],
            format!("{DAG30} | . as $x | [1, input]"),
            "1\n2\n",
            "[1,2]\n",
            "",
            0,
        ),
        // Multi-document loop: each iteration consumes the next stdin document in order.
        (
            &["-c"],
            format!("{DAG30} | . as $x | [1, input]"),
            "1\n2\n3\n4\n",
            "[1,2]\n[1,4]\n",
            "",
            0,
        ),
        // Multiple `input` calls inside the same shared-value stage.
        (
            &["-c"],
            format!("{DAG30} | . as $x | input, input"),
            "1\n2\n3\n",
            "2\n3\n",
            "",
            0,
        ),
        // `input` before AND inside the shared-value stage share the exact same queue.
        (
            &["-c"],
            format!("[input, ({DAG30} | . as $x | input)]"),
            "1\n2\n3\n",
            "[2,3]\n",
            "",
            0,
        ),
        // `inputs` drains remaining stdin documents.
        (
            &["-c"],
            format!("{DAG30} | . as $x | [1, inputs]"),
            "1\n2\n3\n4\n",
            "[1,2,3,4]\n",
            "",
            0,
        ),
        // `first(inputs)` consumes only one document per main iteration, leaving the rest for
        // the CLI loop.
        (
            &["-c"],
            format!("{DAG30} | . as $x | first(inputs)"),
            "1\n2\n3\n4\n",
            "2\n4\n",
            "",
            0,
        ),
        // `--null-input` (`-n`) + `input` and `inputs`.
        (
            &["-nc"],
            format!("{DAG30} | . as $x | [1, input]"),
            "10\n20\n",
            "[1,10]\n",
            "",
            0,
        ),
        (
            &["-nc"],
            format!("{DAG30} | . as $x | [1, inputs]"),
            "10\n20\n",
            "[1,10,20]\n",
            "",
            0,
        ),
        // `label`/`break` combined with `input` (succeeding and EOF).
        (
            &["-c"],
            format!("{DAG30} | label $out | (. as $x | input), break $out"),
            "1\n2\n",
            "2\n",
            "",
            0,
        ),
        (
            &["-c"],
            format!("{DAG30} | label $out | (. as $x | input), break $out"),
            "1\n",
            "",
            "jq: error (at <stdin>:1): break\n",
            5,
        ),
        // Parse error on the next stdin document is catchable inside the shared-value stage.
        (
            &["-c"],
            format!("{DAG30} | . as $x | try input catch \"parse-err\""),
            "1\n{bad\n",
            "\"parse-err\"\n",
            "",
            0,
        ),
        // Raw input (`-R`) with `input` and `input_line_number` over `DAG30`.
        (
            &["-Rc"],
            format!("{DAG30} | . as $x | [input, input_line_number]"),
            "alpha\nbeta\ngamma\ndelta\n",
            "[\"beta\",2]\n[\"delta\",4]\n",
            "",
            0,
        ),
        // JSON `input` + `input_line_number` over `DAG30`.
        (
            &["-c"],
            format!("{DAG30} | . as $x | [input, input_line_number]"),
            "1\n2\n3\n4\n",
            "[2,2]\n[4,4]\n",
            "",
            0,
        ),
    ];

    for (flags, program, stdin, stdout, stderr, exit) in cases {
        let (out, err, code, shared) = run(flags, program, Some(stdin), dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*stdout, *stderr, *exit),
            "{flags:?} {program} on {stdin:?}"
        );
        assert!(shared > 0, "{program}: expected shared run, got {shared}");
    }
    Ok(())
}

#[test]
fn shared_value_leaf_paths_at_n30_8533() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Issue #8533 row 3: `. as $x | [1] | leaf_paths` runs shared via walking `PathWalk::leaves`.
    let program = format!("{DAG30} | . as $x | [1] | leaf_paths");
    let (out, err, code, shared) = run(&["-c"], &program, Some("1\n"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("[0]\n", "", 0));
    assert!(shared > 0, "{program}: expected shared run, got {shared}");

    // Streaming `first(leaf_paths)` directly over the N=30 DAG yields the leftmost depth-60 leaf
    // path (two array levels per iteration) at once without expanding the 2^30 tree.
    let deep = format!("{DAG30} | . as $x | first(leaf_paths)");
    let want_path = format!("[{}]\n", vec!["0"; 60].join(","));
    let (out, err, code, shared) = run(&["-c"], &deep, Some("1\n"), dir.path())?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (want_path.as_str(), "", 0)
    );
    assert!(shared > 0, "{deep}: expected shared run, got {shared}");

    // `label`/`break` + `leaf_paths` together also stays on the shared-value fast path.
    let both = format!("{DAG30} | label $out | (. as $x | [1] | leaf_paths), break $out");
    let (out, err, code, shared) = run(&["-c"], &both, Some("1\n"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("[0]\n", "", 0));
    assert!(shared > 0, "{both}: expected shared run, got {shared}");

    // `reduce leaf_paths` with an early `break` streams via `PathWalk::leaves` without expanding
    // the 2^30 DAG.
    let reduce_break = format!("{DAG30} | label $out | reduce leaf_paths as $p (0; break $out)");
    let (out, err, code, shared) = run(&["-c"], &reduce_break, Some("1\n"), dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("", "", 0));
    assert!(
        shared > 0,
        "{reduce_break}: expected shared run, got {shared}"
    );
    Ok(())
}
