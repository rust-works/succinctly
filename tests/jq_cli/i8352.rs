//! #8352: with a recursive `def` in scope, `map(. + 1)` cost the call machine 1.33x the shipped
//! route's instructions on 300,000 numbers (582M against 432M): the element loop is cheap, but
//! `. + 1` was an `Interp` leaf, about 1,300 instructions a call. `. op N` and `N op .`, `N` a
//! number constant, now answer over a number input with the machine's own arithmetic; any other
//! input, and an error, still take the interpreter.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c`, the same
//! program and the input on standard input. Each row runs on the machine, with a recursive `def`
//! in scope, over standard input (a value) and over a file (a node of the document), and on the
//! shipped route (the same program without the `def`).

use anyhow::Result;

use crate::{run_jq_full, spawn_jq_with_env};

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

/// Each row on the machine (over standard input and over a file) and on the shipped route.
fn check(rows: &[(&str, &str, &str, &str, i32)]) -> Result<()> {
    for (program, input, stdout, stderr, exit) in rows {
        let want = ((*stdout).to_string(), (*stderr).to_string(), *exit);
        let with_def = format!("{DEF}{program}");
        let machine = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(machine, want, "machine: {program} on {input}");
        let (over_file, taken) = run_over_file(program, input)?;
        assert_eq!(over_file, want, "machine over a file: {program} on {input}");
        assert!(taken, "the machine did not take {program}");
        // The shipped route is the same program without the `def`: `run_jq_shipped` would read a
        // failing `map` as no output (#8365).
        let shipped = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!(shipped, want, "shipped: {program} on {input}");
    }
    Ok(())
}

/// `(program, input, stdout, stderr, exit)`.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    ("map(. + 1)", "[1,-2,0,2.5,1e3]", "[2,-1,1,3.5,1001]\n", "", 0),
    ("map(. - 1)", "[1,-2,0,2.5]", "[0,-3,-1,1.5]\n", "", 0),
    ("map(. * 2) | add", "[1,2,3,0.5]", "13\n", "", 0),
    ("map(. / 2)", "[1,4,-3,0]", "[0.5,2,-1.5,0]\n", "", 0),
    ("map(. % 3)", "[7,-7,6,3.9,-0.5]", "[1,-1,0,0,0]\n", "", 0),
    ("map(1 - .)", "[1,-2,0,2.5]", "[0,3,1,-1.5]\n", "", 0),
    ("map(10 / .)", "[1,4,-3]", "[10,2.5,-3.3333333333333335]\n", "", 0),
    ("map(100 % .)", "[7,-7,3]", "[2,2,1]\n", "", 0),
    ("map(2 * .)", "[1,2.25]", "[2,4.5]\n", "", 0),
    ("map(1 + .)", "[1,2.25]", "[2,3.25]\n", "", 0),
    ("map(. + 1)", "[9223372036854775807,-9223372036854775808,9007199254740993]", "[9223372036854776000,-9223372036854776000,9007199254740992]\n", "", 0),
    ("map(. * 2)", "[9223372036854775807,4611686018427387904]", "[18446744073709552000,9223372036854776000]\n", "", 0),
    ("map(. - 1)", "[-9223372036854775808]", "[-9223372036854776000]\n", "", 0),
    ("map(. + 0)", "[1.0,1.50,100000000000000000000,1e1000,-0.0,0e10]", "[1,1.5,1e+20,1.7976931348623157e+308,0,0]\n", "", 0),
    ("map(. * 1)", "[1.0,100000000000000000000,1e1000,-0.0]", "[1,1e+20,1.7976931348623157e+308,-0]\n", "", 0),
    ("map(. + 1e1000)", "[1,-1]", "[1.7976931348623157e+308,1.7976931348623157e+308]\n", "", 0),
    ("map(. + 0.1)", "[0.2,1e-320]", "[0.30000000000000004,0.1]\n", "", 0),
    ("map(. + 100000000000000000000)", "[1,0]", "[1e+20,1e+20]\n", "", 0),
    ("map(. / 0)", "[1]", "", "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided because the divisor is zero\n", 5),
    ("map(. % 0)", "[1]", "", "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided (remainder) because the divisor is zero\n", 5),
    ("map(1 / .)", "[0]", "", "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided because the divisor is zero\n", 5),
    ("map(5 % .)", "[0]", "", "jq: error (at <stdin>:0): number (5) and number (0) cannot be divided (remainder) because the divisor is zero\n", 5),
    ("map(. / 0.0)", "[0]", "", "jq: error (at <stdin>:0): number (0) and number (0.0) cannot be divided because the divisor is zero\n", 5),
    ("map(. % 0.4)", "[5]", "", "jq: error (at <stdin>:0): number (5) and number (0.4) cannot be divided (remainder) because the divisor is zero\n", 5),
    ("map(. % 1e30)", "[5]", "[5]\n", "", 0),
    ("map(. + 1)", "[\"a\"]", "", "jq: error (at <stdin>:0): string (\"a\") and number (1) cannot be added\n", 5),
    ("map(. + 1)", "[null]", "[1]\n", "", 0),
    ("map(. - 1)", "[null]", "", "jq: error (at <stdin>:0): null (null) and number (1) cannot be subtracted\n", 5),
    ("map(. + 1)", "[[1]]", "", "jq: error (at <stdin>:0): array ([1]) and number (1) cannot be added\n", 5),
    ("map(. * 2)", "[\"ab\"]", "[\"abab\"]\n", "", 0),
    ("map(. * 0)", "[\"ab\"]", "[\"\"]\n", "", 0),
    ("map(2 * .)", "[\"ab\"]", "[\"abab\"]\n", "", 0),
    ("map(. / 2)", "[\"a,b\"]", "", "jq: error (at <stdin>:0): string (\"a,b\") and number (2) cannot be divided\n", 5),
    ("map(. + 1)", "[{\"a\":1}]", "", "jq: error (at <stdin>:0): object ({\"a\":1}) and number (1) cannot be added\n", 5),
    ("map(. - 1)", "[true]", "", "jq: error (at <stdin>:0): boolean (true) and number (1) cannot be subtracted\n", 5),
    ("map(try (. / 0) catch .)", "[1,2]", "[\"number (1) and number (0) cannot be divided because the divisor is zero\",\"number (2) and number (0) cannot be divided because the divisor is zero\"]\n", "", 0),
    ("map((. + 1)?)", "[1,\"a\",2]", "[2,3]\n", "", 0),
    ("[.[] | . + 1]", "[1,2]", "[2,3]\n", "", 0),
    (".[] | . * 3", "[1,2]", "3\n6\n", "", 0),
    ("first(.[] | . + 1)", "[5,6]", "6\n", "", 0),
    ("[limit(2; .[] | . - 1)]", "[5,6,7]", "[4,5]\n", "", 0),
    ("path(map(. + 1))", "[1]", "", "jq: error (at <stdin>:0): Invalid path expression with result [2]\n", 5),
    ("reduce .[] as $x (0; . + 1)", "[1,2,3]", "3\n", "", 0),
    ("map(select(. % 2 == 0) | . + 1)", "[1,2,3,4]", "[3,5]\n", "", 0),
    ("def f: . + 1; map(f)", "[1,2]", "[2,3]\n", "", 0),
    ("map(. + 1 | . * 2)", "[1,2]", "[4,6]\n", "", 0),
    ("map(. + .)", "[1,2]", "[2,4]\n", "", 0),
    (". + 1", "3", "4\n", "", 0),
    ("map_values(. + 1)", "{\"a\":1,\"b\":2.5}", "{\"a\":2,\"b\":3.5}\n", "", 0),
    ("map(. + 1) | add", "[1,2,3]", "9\n", "", 0),
];

#[test]
fn number_arithmetic_answers_as_jq_does_8352() -> Result<()> {
    check(ROWS)
}

/// A path step is no constant (`.[0]`, `.[-1]`, `.a`, `.["a"]`): its key was cached under the
/// step's address beside the constants, so from the second element on, `. + .[0]` read the key
/// `0` as a constant `K` (a silent `[null,0]` for `[null,null]`, an error, or the wrong one).
const PATH_STEP_ROWS: &[(&str, &str, &str, &str, i32)] = &[
    ("[.[] | . + .[0]]", "[null,null]", "[null,null]\n", "", 0),
    ("[.[] | . + .[0]]", "[[[1]],[[2]]]", "[[[1],1],[[2],2]]\n", "", 0),
    ("[.[] | .[1] - .]", "[[1,[2]],[3,[4]]]", "[[2],[4]]\n", "", 0),
    ("[.[] | try (. + .[0]) catch \"err\"]", "[1,2]", "[\"err\",\"err\"]\n", "", 0),
    ("[range(3)] | map(try (. + .a) catch .)", "null", "[\"Cannot index number with string \\\"a\\\"\",\"Cannot index number with string \\\"a\\\"\",\"Cannot index number with string \\\"a\\\"\"]\n", "", 0),
    ("[.[] | try (. * .a) catch \"err\"]", "[1,2,3]", "[\"err\",\"err\",\"err\"]\n", "", 0),
    ("[.[] | . + .[-1]]", "[null,null]", "[null,null]\n", "", 0),
    ("[.[] | try (. + .[\"a\"]) catch \"err\"]", "[{\"a\":1},{\"a\":2}]", "[\"err\",\"err\"]\n", "", 0),
    ("[.[] | .a + .a]", "[{\"a\":[1]},{\"a\":[2]}]", "[[1,1],[2,2]]\n", "", 0),
    ("[.[] | path(.a | select(. + .b == null))]", "[{\"a\":null},{\"a\":null}]", "[[\"a\"],[\"a\"]]\n", "", 0),
];

#[test]
fn a_path_step_is_no_constant_8352() -> Result<()> {
    check(PATH_STEP_ROWS)
}
