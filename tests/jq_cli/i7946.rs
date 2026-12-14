//! #7946: a value that shares its sub-values (a DAG, cheap in jq through reference counting) used
//! to cost time and memory exponential in its depth when it reached a stage no owned door answers:
//! the bridge wrote it out as JSON text and indexed that, and a DAG's text doubles with each level.
//! The bridge now asks, once its text passes `BRIDGE_PROBE_TEXT` (256 KiB), whether the value
//! writes out to at least `BRIDGE_SHARING_RATIO` (4x) the nodes it holds, by a walk capped at
//! `BRIDGE_PROBE_NODES`, and asks again uncapped past `BRIDGE_TEXT_BUDGET` (16 MiB). When it does
//! and the stage compiles on the call machine as a standalone program, the bridge stops writing
//! and runs the stage over the value as it is held.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc`. A run on
//! the call machine is seen through `SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG`, which gets a
//! `shared` line for each such run (and an `asked` line for each question), and
//! `SUCCINCTLY_DEBUG_BRIDGE_TEXT_BUDGET` lowers both limits so small values reach them too.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use crate::succinctly_bin;

const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";
const BUDGET: &str = "SUCCINCTLY_DEBUG_BRIDGE_TEXT_BUDGET";

/// A DAG of depth 3 whose leaves keep their key order and their numbers' literal text (`1.000`,
/// `100000000000000000000`, `1e1000`) and hold a non-ASCII string: it writes out to more than four
/// times the nodes it holds, so with a budget of 0 every stage the bridge reaches runs shared.
const DAG3: &str = r#"reduce range(3) as $i ({"z":1.000,"a":[100000000000000000000,1e1000,"é"]}; {b: ., a: [., $i]})"#;

/// Long enough for a debug build to answer each deep row in well under a second, and far too short
/// for the exponential bridge: on main before the fix, the N=28 `. as $x | 1` row wrote 1.49 GB and
/// took 7.75 s in a release build (the issue's AVX2 measurement).
const DEADLINE: Duration = Duration::from_secs(60);

/// `(stdout, stderr, exit, shared runs)` of `succinctly jq -nc <program>` with `stdin` (closed
/// when `None`), killed and failed past [`DEADLINE`]. `budget` sets the bridge's text budget in
/// bytes.
fn run(
    program: &str,
    budget: Option<&str>,
    stdin: Option<&str>,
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
        .args(["jq", "-nc", program])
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

type Row<'a> = (&'a str, &'a str, &'a str, i32);

fn check(rows: &[Row], prefix: &str, budget: Option<&str>, shared: bool) -> Result<()> {
    check_over(rows, prefix, budget, None, shared)
}

fn check_over(
    rows: &[Row],
    prefix: &str,
    budget: Option<&str>,
    stdin: Option<&str>,
    shared: bool,
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for &(stage, stdout, stderr, exit) in rows {
        let program = format!("{prefix}{stage}");
        let (out, err, code, runs) = run(&program, budget, stdin, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (stdout, stderr, exit),
            "{program}"
        );
        assert_eq!(runs > 0, shared, "{program}: {runs} shared runs");
    }
    Ok(())
}

/// The issue's shapes at N=28, where the text written to the bridge would be gigabytes: each
/// answers at once, as jq does, and runs on the call machine over the shared value. A bind reads
/// its `$x` (`. as $x | $x | 1`): since #8433 the bind door answers `. as $x | BODY` whose `BODY`
/// never reads `$x` as `BODY`, so the issue's `. as $x | 1` no longer reaches the bridge (see
/// [`unread_binds_answer_without_the_bridge_8433`]).
#[test]
fn deep_dags_past_the_budget_run_shared_7946() -> Result<()> {
    let rows: &[Row] = &[
        (
            "reduce range(28) as $i (0; [., .]) | . as $x | $x | 1",
            "1\n",
            "",
            0,
        ),
        ("reduce range(28) as $i (0; [., .]) | numbers", "", "", 0),
        (
            "reduce range(28) as $i (0; [., .]) | [.[] | 1]",
            "[1,1]\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | first(.[]) | length",
            "2\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | reduce .[] as $y (0; . + 1)",
            "2\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | .[0] | . as $x | $x | 1",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | select(true) | . as $x | $x | 1",
            "1\n",
            "",
            0,
        ),
        (
            r#"reduce range(28) as $i ("a"; {a: ., b: .}) | . as $x | $x | keys"#,
            "[\"a\",\"b\"]\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; . as $x | [$x, $x]) | . as [$a] | 1",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | . as $x | $x | length",
            "2\n",
            "",
            0,
        ),
        // A fold whose step reaches the bridge: each step past the budget runs shared.
        (
            "reduce range(28) as $i (0; [., .] | .) | length",
            "2\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; . as $x | $x | [$x, $x]) | length",
            "2\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; . as $x | $x | [$x, .]) | .[1] | length",
            "2\n",
            "",
            0,
        ),
    ];
    check(rows, "", None, true)?;
    // #8514: plain `. as $x | [$x, ...]` fold steps are now answered directly off the owned tree
    // by the stream door (`Element::As`) with no bridge or shared run.
    let direct_fold_rows: &[Row] = &[
        (
            "reduce range(28) as $i (0; [., .]) | map(length)",
            "[2,2]\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; . as $x | [$x, $x]) | length",
            "2\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; . as $x | [$x, .]) | .[1] | length",
            "2\n",
            "",
            0,
        ),
    ];
    check(direct_fold_rows, "", None, false)
}

/// #8433: the issue's binds whose body never reads `$x` are answered by the bind door, with no
/// bridge and so no shared run, and still at once.
#[test]
fn unread_binds_answer_without_the_bridge_8433() -> Result<()> {
    let rows: &[Row] = &[
        (
            "reduce range(28) as $i (0; [., .]) | . as $x | 1",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | .[0] | . as $x | 1",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | select(true) | . as $x | 1",
            "1\n",
            "",
            0,
        ),
        (
            r#"reduce range(28) as $i ("a"; {a: ., b: .}) | . as $x | keys"#,
            "[\"a\",\"b\"]\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i (0; [., .]) | . as $x | length",
            "2\n",
            "",
            0,
        ),
    ];
    check(rows, "", None, false)?;
    check(
        &[(". as $x | 1", "1\n", "", 0)],
        &format!("{DAG3} | "),
        Some("0"),
        false,
    )
}

/// The issue's recursions at depth 30, and a DAG under a program with a recursive `def`: the call
/// machine runs these whole, so no bridge is reached; they still answer at once.
///
/// A regression guard, not a pin of this change: it passes before it too (#7946's review). It
/// holds the issue's own programs to answering at once whatever the route, so a change that sent
/// them back to the bridge would fail here.
#[test]
fn deep_recursions_answer_at_once_7946() -> Result<()> {
    let rows: &[Row] = &[
        ("def f: if . > 0 then {a: (. - 1 | [f])} | try (.[], .) catch . else . end; first(30 | f) | length", "2\n", "", 0),
        ("def f: if . > 0 then {a: (. - 1 | [f])} | (.[-1:][], .) else . end; first(30 | f) | length", "", "jq: error (at <unknown>): Cannot index object with object\n", 5),
        ("def f: if . > 0 then {a: (. - 1 | [f])} | ((.[], .) | .) else . end; first(30 | f) | length", "2\n", "", 0),
        ("def f: if . > 0 then {a: (. - 1 | [f])} | (.[], .) else . end; first(30 | f) | . as $x | 1", "1\n", "", 0),
        ("def f: if . > 0 then {a: (. - 1 | [f])} | (.[], .) else . end; [first(30 | f) | numbers]", "[]\n", "", 0),
        ("def f: if . > 0 then {a: (. - 1 | [f])} | (.[], .) else . end; first(30 | f) | map(1)", "[1,1]\n", "", 0),
        ("def d($n): if $n <= 0 then . else d($n - 1) end; reduce range(28) as $i (0; [., .]) | . as $x | 1", "1\n", "", 0),
    ];
    check(rows, "", None, false)
}

/// With a budget of 0, every stage the bridge reaches over [`DAG3`] runs shared and answers as jq
/// does: key order and number literals kept, `debug` and `stderr` on stderr in order, early exit
/// through `limit` and `first`, an error raised inside the stage (with the value in its message),
/// and one caught there.
#[test]
fn stages_over_a_shared_value_answer_as_jq_7946() -> Result<()> {
    let rows: &[Row] = &[
        (". as $x | $x | 1", "1\n", "", 0),
        ("numbers", "", "", 0),
        // Every type filter, run natively over a value (#7946's review).
        (
            "[.. | [(nulls|0), (booleans|1), (numbers|2), (strings|3), (arrays|4), (objects|5), (iterables|6), (scalars|7), (values|8)]] | unique",
            "[[2,7,8],[3,7,8],[4,6,8],[5,6,8]]\n",
            "",
            0,
        ),
        ("[paths] | length", "68\n", "", 0),
        ("reduce .. as $y (0; . + 1)", "69\n", "", 0),
        (". as $x | [$x.b.b.b.z, $x.a[1]]", "[1.000,2]\n", "", 0),
        ("[.. | scalars] | unique", "[0,1.000,2,100000000000000000000,1E+1000,\"é\"]\n", "", 0),
        ("[.[] | keys]", "[[\"a\",\"b\"],[0,1]]\n", "", 0),
        ("del(.b) | keys", "[\"a\"]\n", "", 0),
        ("[limit(3; .. | numbers)]", "[1.000,100000000000000000000,1E+1000]\n", "", 0),
        ("first(.. | strings)", "\"é\"\n", "", 0),
        ("[limit(2; .[])] | length", "2\n", "", 0),
        ("[first(.[]), first(.[])] | map(type)", "[\"object\",\"object\"]\n", "", 0),
        (r#"[.. | numbers | debug("n")] | length"#, "31\n", "[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n[\"DEBUG:\",\"n\"]\n", 0),
        ("[.. | numbers | stderr] | length", "31\n", "1.0001000000000000000000001E+10001.0001000000000000000000001E+100001.0001000000000000000000001E+10001.0001000000000000000000001E+1000011.0001000000000000000000001E+10001.0001000000000000000000001E+100001.0001000000000000000000001E+10001.0001000000000000000000001E+1000012", 0),
        (r#".a[1] + "x""#, "", "jq: error (at <unknown>): number (2) and string (\"x\") cannot be added\n", 5),
        (".a[1] / 0", "", "jq: error (at <unknown>): number (2) and number (0) cannot be divided because the divisor is zero\n", 5),
        ("try (.b | error) catch type", "\"object\"\n", "", 0),
        (r#"[splits("a")?]"#, "[]\n", "", 0),
        (". as $x | $x | error", "", "jq: error (at <unknown>) (not a string): {\"b\":{\"b\":{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},\"a\":[{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},1]},\"a\":[{\"b\":{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},\"a\":[{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},1]},2]}\n", 5),
        ("[.[] | debug | type]", "[\"object\",\"array\"]\n", "[\"DEBUG:\",{\"b\":{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},\"a\":[{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},1]}]\n[\"DEBUG:\",[{\"b\":{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},\"a\":[{\"b\":{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},\"a\":[{\"z\":1.000,\"a\":[100000000000000000000,1E+1000,\"é\"]},0]},1]},2]]\n", 0),
        (". as $x | [$__loc__.line, ($x | length)]", "[1,2]\n", "", 0),
    ];
    check(rows, &format!("{DAG3} | "), Some("0"), true)?;
    // Answered directly off the owned tree without bridging or shared call-machine runs.
    let direct_rows: &[Row] = &[
        (
            "map_values(type)",
            "{\"b\":\"object\",\"a\":\"array\"}\n",
            "",
            0,
        ),
        ("to_entries | map(.key)", "[\"b\",\"a\"]\n", "", 0),
        ("tojson | length", "513\n", "", 0),
    ];
    check(direct_rows, &format!("{DAG3} | "), Some("0"), false)
}

/// The type filters over a shared value that holds `null`, `true` and `false` as well, at budget
/// 0 (#7946's review): each filter keeps its own kinds (`nulls` and `booleans` among them, which
/// [`DAG3`] cannot tell apart), and as a `paths(f)` condition `nulls` and `false` select nothing.
#[test]
fn type_filters_over_a_shared_value_answer_as_jq_7946() -> Result<()> {
    let producer = r#"reduce range(3) as $i ({"n":null,"t":true,"f":false,"x":1.000,"s":"é","a":[]}; {b: ., a: [., $i, null, false]}) | "#;
    let rows: &[Row] = &[
        (
            "[([.. | nulls] | length), ([.. | booleans] | length), ([.. | values] | length), ([.. | scalars] | length), ([.. | iterables] | length), ([.. | numbers] | length), ([.. | strings] | length), ([.. | arrays] | length), ([.. | objects] | length)]",
            "[15,23,76,61,30,15,8,15,15]\n",
            "",
            0,
        ),
        (
            "[([.. | booleans] | unique), ([.. | nulls] | unique), ([.. | scalars] | unique)]",
            "[[false,true],[null],[null,false,true,0,1.000,2,\"é\"]]\n",
            "",
            0,
        ),
        (
            "[.. | [(nulls|0), (booleans|1), (numbers|2), (strings|3), (arrays|4), (objects|5), (iterables|6), (scalars|7), (values|8)]] | unique",
            "[[0,7],[1,7,8],[2,7,8],[3,7,8],[4,6,8],[5,6,8]]\n",
            "",
            0,
        ),
        ("[paths(booleans)] | length", "8\n", "", 0),
        ("[paths(nulls)]", "[]\n", "", 0),
    ];
    check(rows, producer, Some("0"), true)
}

/// Stages the shared run does not take keep today's bridge: one whose path form asks a value's
/// identity (`path(...)`) or that reads a succinctly extension (`key`). (`input` and `label`/
/// `break` moved onto the shared run in #8533.) A value whose text is under four times its nodes
/// (no sharing to speak of) is written out even past the budget, and under the default budget a
/// small DAG is too.
#[test]
fn the_bridge_keeps_what_the_shared_run_does_not_take_7946() -> Result<()> {
    let rows: &[Row] = &[
        (". as $x | [1] | path(.[0])", "[0]\n", "", 0),
        (". as $x | key", "", "", 0),
    ];
    check(rows, &format!("{DAG3} | "), Some("0"), false)?;
    let unshared: &[Row] = &[("[range(10) | [.]] | . as $x | length", "10\n", "", 0)];
    check(unshared, "", Some("0"), false)?;
    let under_budget: &[Row] = &[
        (". as $x | 1", "1\n", "", 0),
        (
            "map_values(type)",
            "{\"b\":\"object\",\"a\":\"array\"}\n",
            "",
            0,
        ),
    ];
    check(under_budget, &format!("{DAG3} | "), None, false)
}

/// A fold's step that reads a name bound outside it runs shared with the name's value: the
/// evaluator writes an outer `$v` and the loop's `$i` into the step as literals before it runs, and
/// `$__loc__` is the program's own. Since #8533, a step that reads `input` also runs shared over
/// the same queue the program's other reads share.
#[test]
fn fold_steps_reading_outer_names_7946() -> Result<()> {
    let rows: &[Row] = &[
        (
            r#""v" as $v | reduce range(28) as $i ([0]; [., ., $v, $i] | .) | [.[2], .[3], (.[0] | length)]"#,
            "[\"v\",27,4]\n",
            "",
            0,
        ),
        (
            "reduce range(28) as $i ([0]; . as $x | [$x, $x, $__loc__.line]) | [.[2], (.[1] | length)]",
            "[1,3]\n",
            "",
            0,
        ),
    ];
    check(rows, "", None, true)?;
    // #8514: `. as $x | [$x, $x, $v, $i]` now answers directly off the owned tree without bridging.
    let direct_rows: &[Row] = &[(
        r#""v" as $v | reduce range(28) as $i ([0]; . as $x | [$x, $x, $v, $i]) | [.[2], .[3], (.[0] | length)]"#,
        "[\"v\",27,4]\n",
        "",
        0,
    )];
    check(direct_rows, "", None, false)?;
    let inputs: &[Row] = &[
        (
            "reduce range(12) as $i ([0]; . as $x | [$x, $x, input]) | .[2]",
            "12\n",
            "",
            0,
        ),
        (
            r#"reduce range(12) as $i ([0]; . as $x | [$x, $x, (try input catch "none")]) | .[2]"#,
            "12\n",
            "",
            0,
        ),
    ];
    check_over(
        inputs,
        "",
        Some("0"),
        Some("1 2 3 4 5 6 7 8 9 10 11 12 13"),
        true,
    )
}
