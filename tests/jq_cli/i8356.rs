//! #8356: with a recursive `def` in scope, `contains(N)` over a value the call machine holds
//! went to the bridge, which wrote the value out and indexed it again: 3.4x the shipped route's
//! instructions on `[range(300000)] | contains([5])` (280M against 82M). With `N` a constant or a
//! variable it now answers from the value, with the shipped `owned_contains`; a kind mismatch (the
//! error) still takes the bridge.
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
    ("contains([5])", "[1,5,[1],{\"a\":[1,2]}]", "true\n", "", 0),
    ("contains([6])", "[1,5]", "false\n", "", 0),
    ("contains([[1]])", "[1,5,[1,2]]", "true\n", "", 0),
    ("contains([{\"a\":[2]}])", "[1,{\"a\":[1,2],\"b\":0}]", "true\n", "", 0),
    ("contains([])", "[]", "true\n", "", 0),
    ("contains(\"b\")", "\"abc\"", "true\n", "", 0),
    ("contains(\"bd\")", "\"abc\"", "false\n", "", 0),
    ("contains(\"\")", "\"\"", "true\n", "", 0),
    ("contains(\"b\")", "\"a\\u0000b\"", "true\n", "", 0),
    ("contains({\"a\":[1]})", "{\"a\":[1,2],\"b\":1}", "true\n", "", 0),
    ("contains({\"c\":null})", "{\"a\":1}", "false\n", "", 0),
    ("contains({})", "{\"a\":1}", "true\n", "", 0),
    ("contains(1)", "1", "true\n", "", 0),
    ("contains(1.0)", "1", "true\n", "", 0),
    ("contains(2)", "1", "false\n", "", 0),
    ("contains(null)", "null", "true\n", "", 0),
    ("contains(true)", "true", "true\n", "", 0),
    ("contains(false)", "true", "", "jq: error (at <stdin>:0): boolean (true) and boolean (false) cannot have their containment checked\n", 5),
    ("contains(\"a\")", "[1]", "", "jq: error (at <stdin>:0): array ([1]) and string (\"a\") cannot have their containment checked\n", 5),
    ("contains([1])", "{\"a\":1}", "", "jq: error (at <stdin>:0): object ({\"a\":1}) and array ([1]) cannot have their containment checked\n", 5),
    ("contains(1)", "\"1\"", "", "jq: error (at <stdin>:0): string (\"1\") and number (1) cannot have their containment checked\n", 5),
    ("contains({\"a\":1})", "null", "", "jq: error (at <stdin>:0): null (null) and object ({\"a\":1}) cannot have their containment checked\n", 5),
    ("contains([1,\"a\"])", "[1,\"a\",[\"x\"]]", "true\n", "", 0),
    ("contains([\"a\",2])", "[1,\"a\"]", "false\n", "", 0),
    (". as $x | contains($x)", "{\"a\":[1,{\"b\":\"cd\"}]}", "true\n", "", 0),
    ("[5] as $n | contains($n)", "[1,5]", "true\n", "", 0),
    ("contains(.[0])", "[[1],2]", "false\n", "", 0),
    ("contains([1],[9])", "[1,2]", "true\nfalse\n", "", 0),
    ("[contains(\"a\",\"z\")]", "\"abc\"", "[true,false]\n", "", 0),
    ("try contains(\"a\") catch .", "[1]", "\"array ([1]) and string (\\\"a\\\") cannot have their containment checked\"\n", "", 0),
    ("contains(\"a\")?", "[1]", "", "", 0),
    ("first(contains([1]))", "[1]", "true\n", "", 0),
    ("path(contains([1]))", "[1]", "", "jq: error (at <stdin>:0): Invalid path expression with result true\n", 5),
    ("def contains($x): \"mine\"; contains(1)", "[1]", "\"mine\"\n", "", 0),
    ("map(contains(\"b\"))", "[\"abc\",\"x\",\"b\"]", "[true,false,true]\n", "", 0),
];

#[test]
fn contains_answers_as_jq_does_8356() -> Result<()> {
    check(ROWS)
}
