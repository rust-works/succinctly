//! #8357: with a recursive `def` in scope the call machine ran a `paths` whose outputs are not
//! collected as the prelude's `path(..) | select(length > 0)`, 2.3x the shipped route's
//! instructions on `[range(300000)] | paths | length` (2817M against 1193M). The machine now walks
//! the value itself, a path per resume, so a consumer that stops early (`first`, `limit`,
//! `label`/`break`) still stops the walk, as the prelude's stream did and the shipped route's
//! collected `paths` does not.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c`, the same
//! program and the input on standard input. Each row runs on the machine, with a recursive `def`
//! in scope, over standard input (a value) and over a file (a node of the document), and on the
//! shipped evaluators (`run_jq_shipped`).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped, spawn_jq_with_env};

/// A recursive `def` the program never calls: its presence is what hands the program to the
/// machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `succinctly jq -c <DEF><program>` over `input` in a file, the document route (standard input is
/// read as a value): its stdout, its stderr with the file's path read as `<stdin>`, its exit
/// status, and whether the call machine took the program (`SUCCINCTLY_DEBUG_CALL_MACHINE_LOG`).
fn run_over_file(program: &str, input: &str) -> Result<((String, String, i32), bool)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.json");
    std::fs::write(&path, input)?;
    let log = dir.path().join("decisions.log");
    let with_def = format!("{DEF}{program}");
    let file = path.to_string_lossy().into_owned();
    let (output, exit) = spawn_jq_with_env(
        &["-c", &with_def, &file],
        "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG",
        &log,
        None,
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?.replace(&file, "<stdin>");
    let taken = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .any(|line| line == "taken");
    Ok(((stdout, stderr, exit), taken))
}

/// Each row on the machine (over standard input and over a file) and on the shipped evaluators.
fn check(rows: &[(&str, &str, &str, &str, i32)]) -> Result<()> {
    for (program, input, stdout, stderr, exit) in rows {
        let want = ((*stdout).to_string(), (*stderr).to_string(), *exit);
        let with_def = format!("{DEF}{program}");
        let machine = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(machine, want, "machine: {program} on {input}");
        let (over_file, taken) = run_over_file(program, input)?;
        assert_eq!(over_file, want, "machine over a file: {program} on {input}");
        assert!(taken, "the machine did not take {program}");
        let shipped = run_jq_shipped(&["-c", &with_def], Some(input))?;
        assert_eq!(shipped, want, "shipped: {program} on {input}");
    }
    Ok(())
}

/// `(program, input, stdout, stderr, exit)`.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    (
        "paths",
        "[1,[2,[3,[]]],{\"a\":{\"b\":null},\"\":{}}]",
        "[0]\n[1]\n[1,0]\n[1,1]\n[1,1,0]\n[1,1,1]\n[2]\n[2,\"a\"]\n[2,\"a\",\"b\"]\n[2,\"\"]\n",
        "",
        0,
    ),
    (
        "paths",
        "{\"b\":2,\"a\":1,\"c\":[{\"x\":1}]}",
        "[\"b\"]\n[\"a\"]\n[\"c\"]\n[\"c\",0]\n[\"c\",0,\"x\"]\n",
        "",
        0,
    ),
    ("paths", "null", "", "", 0),
    ("paths", "1", "", "", 0),
    ("paths", "\"s\"", "", "", 0),
    ("paths", "[]", "", "", 0),
    ("paths", "{}", "", "", 0),
    ("paths", "[[[]]]", "[0]\n[0,0]\n", "", 0),
    (
        "paths | length",
        "[[1,[2]],{\"a\":[3]}]",
        "1\n2\n2\n3\n1\n2\n3\n",
        "",
        0,
    ),
    ("first(paths)", "[[1,[2]],{\"a\":[3]}]", "[0]\n", "", 0),
    (
        "[limit(3; paths)]",
        "[[1,[2]],{\"a\":[3]}]",
        "[[0],[0,0],[0,1]]\n",
        "",
        0,
    ),
    ("[limit(0; paths)]", "[1]", "[]\n", "", 0),
    ("nth(2; paths)", "[[1,[2]],{\"a\":[3]}]", "[0,1]\n", "", 0),
    ("isempty(paths)", "[]", "true\n", "", 0),
    ("isempty(paths)", "[1]", "false\n", "", 0),
    (
        "label $out | paths | ., break $out",
        "[[1],[2]]",
        "[0]\n",
        "",
        0,
    ),
    (
        "path(paths)",
        "[[1]]",
        "",
        "jq: error (at <stdin>:0): Invalid path expression with result [0]\n",
        5,
    ),
    (
        "paths |= .",
        "[[1]]",
        "",
        "jq: error (at <stdin>:0): Invalid path expression with result [0]\n",
        5,
    ),
    ("try (paths | error) catch .", "[[1]]", "[0]\n", "", 0),
    (
        "paths as $p | getpath($p)",
        "{\"a\":[1,{\"b\":2}]}",
        "[1,{\"b\":2}]\n1\n{\"b\":2}\n2\n",
        "",
        0,
    ),
    (
        "[paths, paths]",
        "[1,[2]]",
        "[[0],[1],[1,0],[0],[1],[1,0]]\n",
        "",
        0,
    ),
    (
        "{a: paths}",
        "[1,[2]]",
        "{\"a\":[0]}\n{\"a\":[1]}\n{\"a\":[1,0]}\n",
        "",
        0,
    ),
    (
        "\"\\(paths)\"",
        "{\"a\":[1]}",
        "\"[\\\"a\\\"]\"\n\"[\\\"a\\\",0]\"\n",
        "",
        0,
    ),
    (
        "[.[]? | paths]",
        "[[1],{\"a\":2},3]",
        "[[0],[\"a\"]]\n",
        "",
        0,
    ),
    (
        "paths | select(length == 2)",
        "[[1,[2]],{\"a\":[3]}]",
        "[0,0]\n[0,1]\n[1,\"a\"]\n",
        "",
        0,
    ),
    ("def paths: \"mine\"; paths", "[1]", "\"mine\"\n", "", 0),
    (
        "def f: paths; [f]",
        "{\"a\":{\"b\":[1]}}",
        "[[\"a\"],[\"a\",\"b\"],[\"a\",\"b\",0]]\n",
        "",
        0,
    ),
    (
        "[paths] == [paths(true)]",
        "{\"a\":{\"b\":[1]}}",
        "true\n",
        "",
        0,
    ),
];

#[test]
fn paths_answers_as_jq_does_8357() -> Result<()> {
    check(ROWS)
}

/// `first(paths)` and `limit` stop the walk where their consumer stops, over 2,000,000 elements,
/// where a leaf that built every path first (as the shipped `paths` does) would hold 2,000,000
/// arrays.
#[test]
fn first_paths_stops_the_walk_8357() -> Result<()> {
    let program = format!("{DEF}[range(2000000)] | first(paths), ([limit(3; paths)] | length)");
    let (out, err, exit) = run_jq_full(&["-nc", &program], None)?;
    assert_eq!((out.as_str(), err.as_str(), exit), ("[0]\n3\n", "", 0));
    Ok(())
}

/// Over a value nested a million levels deep, the walk answers its first path, where a leaf that
/// built every path first refuses past 384 levels (the shipped route's `nesting depth exceeds
/// limit of the native stack`) and jq 1.7.1 segfaults (exit 139), as `limitations.md` records.
#[test]
fn first_paths_of_a_deep_value_answers_8357() -> Result<()> {
    let program = format!("{DEF}reduce range(1000000) as $i (0; [.]) | first(paths)");
    let (out, err, exit) = run_jq_full(&["-nc", &program], None)?;
    assert_eq!((out.as_str(), err.as_str(), exit), ("[0]\n", "", 0));
    Ok(())
}
