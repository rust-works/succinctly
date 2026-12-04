//! #8355: with a recursive `def` in scope the call machine ran `transpose` as the prelude's
//! `[range(0; map(length) | max // 0) as $i | [.[][$i]]]`, 8.2x the shipped route's instructions
//! on `[range(300000)] | transpose?` (2704M against 332M on an Apple M-series laptop). It is now
//! one native leaf, the shipped builtin over a node of the document and its own
//! `transpose_owned` over a value, errors included (`transpose?` over 300,000 numbers is one
//! error). A path expression still runs jq's definition.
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
    ("transpose", "[[1,2],[3]]", "[[1,3],[2,null]]\n", "", 0),
    ("transpose", "[]", "[]\n", "", 0),
    ("transpose", "[[],[]]", "[]\n", "", 0),
    ("transpose", "[0]", "[]\n", "", 0),
    ("transpose", "[null]", "[]\n", "", 0),
    (
        "transpose",
        "[1]",
        "",
        "jq: error (at <stdin>:0): Cannot index number with number\n",
        5,
    ),
    (
        "transpose",
        "[[1],\"ab\"]",
        "",
        "jq: error (at <stdin>:0): Cannot index string with number\n",
        5,
    ),
    (
        "transpose",
        "[{\"a\":1},[2]]",
        "",
        "jq: error (at <stdin>:0): Cannot index object with number\n",
        5,
    ),
    (
        "transpose",
        "[[1],true]",
        "",
        "jq: error (at <stdin>:0): boolean (true) has no length\n",
        5,
    ),
    (
        "transpose",
        "[false]",
        "",
        "jq: error (at <stdin>:0): boolean (false) has no length\n",
        5,
    ),
    (
        "transpose",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
    ),
    (
        "transpose",
        "\"abc\"",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"abc\")\n",
        5,
    ),
    (
        "transpose",
        "{\"a\":[1],\"b\":[2,3]}",
        "[[1,2],[null,3]]\n",
        "",
        0,
    ),
    ("transpose", "{}", "[]\n", "", 0),
    ("transpose", "[null,[1,2]]", "[[null,1],[null,2]]\n", "", 0),
    ("transpose", "[[1,2],null]", "[[1,null],[2,null]]\n", "", 0),
    (
        "transpose",
        "[[1,2.5],[true,\"x\",{\"k\":[]}]]",
        "[[1,true],[2.5,\"x\"],[null,{\"k\":[]}]]\n",
        "",
        0,
    ),
    (
        "transpose",
        "[[],-0.5]",
        "",
        "jq: error (at <stdin>:0): Cannot index number with number\n",
        5,
    ),
    ("transpose?", "[1]", "", "", 0),
    (
        "try transpose catch .",
        "[[1],\"ab\"]",
        "\"Cannot index string with number\"\n",
        "",
        0,
    ),
    (
        "[.[] | [.] | transpose]",
        "[[1,2],[3]]",
        "[[[1],[2]],[[3]]]\n",
        "",
        0,
    ),
    (
        "first(transpose)",
        "[[1,2],[3]]",
        "[[1,3],[2,null]]\n",
        "",
        0,
    ),
    (
        "path(transpose)",
        "[[1,2],[3]]",
        "",
        "jq: error (at <stdin>:0): Invalid path expression with result [[1,3],[2,null]]\n",
        5,
    ),
    (
        "transpose |= .",
        "[[1,2],[3]]",
        "",
        "jq: error (at <stdin>:0): Invalid path expression with result [[1,3],[2,null]]\n",
        5,
    ),
    (
        ". as $x | [$x, $x] | map(transpose)",
        "[[1,2],[3]]",
        "[[[1,3],[2,null]],[[1,3],[2,null]]]\n",
        "",
        0,
    ),
    (
        "def transpose: \"mine\"; transpose",
        "[[1]]",
        "\"mine\"\n",
        "",
        0,
    ),
    ("[limit(1; transpose)]", "[[1],[2]]", "[[[1,2]]]\n", "", 0),
];

#[test]
fn transpose_answers_as_jq_does_8355() -> Result<()> {
    check(ROWS)
}
