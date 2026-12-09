//! #8571: `Compiler::map_fold` extends the call machine's `map(f)` fold (#8377, #8582) to:
//! 1. `map(f) | add` (deferring the first catchable `+` error so `f` runs on every element first),
//! 2. `map(f) | .[k]` for constant integers `k > 0` and `-64 <= k < -1` (falling back cleanly for
//!    larger negative indices),
//! 3. parenthesized heads `(map(f)) | ...`,
//! 4. compound postfix consumers `map(f) | .[k].x` / `.[k].x.y`, and
//! 5. owned-value inputs (`owned_top`, e.g. `[range(N)] | map(d(0)) | length`).
//!
//! Every expected stdout, stderr and exit status was captured from `/usr/bin/jq` (1.7.1, macOS
//! arm64) with `-c` and the same program (including `DEF`).

use anyhow::Result;

use crate::{run_jq_full, spawn_jq_with_env};

/// A recursive `def`: its presence hands the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `succinctly jq -c <DEF><program>` over `input` in a file (a node of the document): its stdout,
/// its stderr with the file's path replaced by `<stdin>`, its exit status, and whether the call
/// machine took the program.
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

/// `(program, input, stdout, stderr, exit)` captured from `/usr/bin/jq` 1.7.1 with `-c`.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    // 1. `map(f) | add`
    ("map(. + 1) | add", "[1,2,3]", "9\n", "", 0),
    ("map(. + 1) | add", "[]", "null\n", "", 0),
    ("map(.) | add", "[null]", "null\n", "", 0),
    ("map(.) | add", "[false]", "false\n", "", 0),
    ("map(.) | add", "[true]", "true\n", "", 0),
    ("map(.) | add", "[false,null]", "false\n", "", 0),
    ("map(.) | add", "[null,false]", "false\n", "", 0),
    (
        "map(.) | add",
        "[false,false]",
        "",
        "jq: error (at <stdin>:0): boolean (false) and boolean (false) cannot be added\n",
        5,
    ),
    ("map(.) | add", "[-0]", "-0\n", "", 0),
    ("map(.) | add", "[0,-0]", "0\n", "", 0),
    ("map(.) | add", "[-0,0]", "0\n", "", 0),
    ("map(.) | add", "[-0,-0]", "-0\n", "", 0),
    ("map(.) | add", "[1.000]", "1.000\n", "", 0),
    ("map(.) | add", "[1.000,null]", "1.000\n", "", 0),
    ("map(.) | add", "[null,1.000]", "1.000\n", "", 0),
    ("map(.) | add", "[1.000,0]", "1\n", "", 0),
    (
        "map(.) | add",
        "[100000000000000000000001]",
        "100000000000000000000001\n",
        "",
        0,
    ),
    (
        "map(.) | add",
        "[100000000000000000000001,0]",
        "1e+23\n",
        "",
        0,
    ),
    (
        "map(.) | add",
        "[9007199254740992,2]",
        "9007199254740994\n",
        "",
        0,
    ),
    ("map(.) | add", r#"["a","b","c"]"#, "\"abc\"\n", "", 0),
    ("map([.]) | add", "[1,2,3]", "[1,2,3]\n", "", 0),
    ("map({a: .}) | add", "[1,2,3]", "{\"a\":3}\n", "", 0),
    ("map(empty) | add", "[1,2,3]", "null\n", "", 0),
    ("map(., . * 10) | add", "[1,2]", "33\n", "", 0),
    ("map(. + 1) | add", r#"{"a":1,"b":2}"#, "5\n", "", 0),
    ("map(. + 1) | add", "{}", "null\n", "", 0),
    (
        "map(. + 1) | add",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        "map(. + 1) | add",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
    ),
    (
        "map(. + 1) | add",
        r#""ab""#,
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"ab\")\n",
        5,
    ),
    (
        r#"map(if . == 3 then error("x") else . end) | add"#,
        r#"[1,"a",3]"#,
        "",
        "jq: error (at <stdin>:0): x\n",
        5,
    ),
    (
        r#"map(if . == 3 then error("x") else . end) | add"#,
        r#"["a",1,3]"#,
        "",
        "jq: error (at <stdin>:0): x\n",
        5,
    ),
    (
        "map(.) | add",
        r#"[1,"a",3]"#,
        "",
        "jq: error (at <stdin>:0): number (1) and string (\"a\") cannot be added\n",
        5,
    ),
    (
        "map(.) | add",
        r#"["a",1,true]"#,
        "",
        "jq: error (at <stdin>:0): string (\"a\") and number (1) cannot be added\n",
        5,
    ),
    (
        "map(.) | add",
        r#"[1,2,"a"]"#,
        "",
        "jq: error (at <stdin>:0): number (3) and string (\"a\") cannot be added\n",
        5,
    ),
    (
        "map(debug) | add",
        r#"[1,"a",3]"#,
        "",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",\"a\"]\n[\"DEBUG:\",3]\njq: error (at <stdin>:0): number (1) and string (\"a\") cannot be added\n",
        5,
    ),
    (
        "label $f | map(if . == 3 then break $f else . end) | add",
        r#"[1,"a",3]"#,
        "",
        "",
        0,
    ),
    (
        r#"try (map(if . == 3 then error("x") else . end) | add) catch ."#,
        r#"[1,"a",3]"#,
        "\"x\"\n",
        "",
        0,
    ),
    (
        "try (map(.) | add) catch .",
        r#"[1,"a",3]"#,
        "\"number (1) and string (\\\"a\\\") cannot be added\"\n",
        "",
        0,
    ),
    ("map(d(1) + 1) | add", "[1,2,3]", "9\n", "", 0),
    // 2. `map(f) | .[k]`
    ("map(. + 1) | .[1]", "[10,20,30,40]", "21\n", "", 0),
    ("map(. + 1) | .[2]", "[10,20,30,40]", "31\n", "", 0),
    ("map(. + 1) | .[4]", "[10,20,30,40]", "null\n", "", 0),
    ("map(. + 1) | .[100]", "[10,20,30,40]", "null\n", "", 0),
    ("map(. + 1) | .[-2]", "[10,20,30,40]", "31\n", "", 0),
    ("map(. + 1) | .[-3]", "[10,20,30,40]", "21\n", "", 0),
    ("map(. + 1) | .[-4]", "[10,20,30,40]", "11\n", "", 0),
    ("map(. + 1) | .[-5]", "[10,20,30,40]", "null\n", "", 0),
    ("map(. + 1) | .[-64]", "[10,20,30,40]", "null\n", "", 0),
    ("map(. + 1) | .[-65]", "[10,20,30,40]", "null\n", "", 0),
    ("map(. + 1) | .[-1000000000]", "[10,20,30,40]", "null\n", "", 0),
    ("map(. + 1) | .[2]", "[]", "null\n", "", 0),
    ("map(. + 1) | .[-2]", "[]", "null\n", "", 0),
    ("map(., . * 10) | .[3]", "[1,2,3]", "20\n", "", 0),
    ("map(., . * 10) | .[-3]", "[1,2,3]", "20\n", "", 0),
    ("map(empty) | .[2]", "[1,2,3]", "null\n", "", 0),
    ("map(empty) | .[-2]", "[1,2,3]", "null\n", "", 0),
    (
        "map(debug) | .[1]",
        "[1,2,3]",
        "2\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "map(debug) | .[-2]",
        "[1,2,3]",
        "2\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        r#"map(if . == 4 then error("late") else . end) | .[1]"#,
        "[1,2,3,4]",
        "",
        "jq: error (at <stdin>:0): late\n",
        5,
    ),
    (
        r#"map(if . == 4 then error("late") else . end) | .[-2]"#,
        "[1,2,3,4]",
        "",
        "jq: error (at <stdin>:0): late\n",
        5,
    ),
    (
        "map(.) | .[1]",
        "[1,1.000,100000000000000000000001]",
        "1.000\n",
        "",
        0,
    ),
    (
        "map(.) | .[-2]",
        "[1,1.000,100000000000000000000001]",
        "1.000\n",
        "",
        0,
    ),
    ("map(. + 1) | .[1]", r#"{"a":1,"b":2}"#, "3\n", "", 0),
    ("map(. + 1) | .[-2]", r#"{"a":1,"b":2}"#, "2\n", "", 0),
    (
        "map(. + 1) | .[2]",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        "map(. + 1) | .[-2]",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    // 3. Parenthesized head
    ("(map(. + 1)) | length", "[1,2,3]", "3\n", "", 0),
    ("((map(. + 1))) | first", "[1,2,3]", "2\n", "", 0),
    ("(map(. + 1)) | .[2]", "[10,20,30]", "31\n", "", 0),
    ("(map(. + 1)) | .[-2]", "[10,20,30]", "21\n", "", 0),
    ("(map(. + 1)) | add", "[1,2,3]", "9\n", "", 0),
    ("(map(. + 1))[1]", "[10,20,30]", "21\n", "", 0),
    (
        r#"(map(if . == 3 then error("late") else . end)) | .[0]"#,
        "[1,2,3]",
        "",
        "jq: error (at <stdin>:0): late\n",
        5,
    ),
    (
        "(map(debug)) | .[0]",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    // 4. Compound `.[k].x` / `.[k].x.y`
    ("map({x: (. + 1)}) | .[0].x", "[10,20,30]", "11\n", "", 0),
    ("map({x: (. + 1)}) | .[2].x", "[10,20,30]", "31\n", "", 0),
    ("map({x: (. + 1)}) | .[-1].x", "[10,20,30]", "31\n", "", 0),
    ("map({x: (. + 1)}) | .[-2].x", "[10,20,30]", "21\n", "", 0),
    (
        "map({x: {y: (. + 1)}}) | .[1].x.y",
        "[10,20,30]",
        "21\n",
        "",
        0,
    ),
    (
        "(map({x: (. + 1)})) | (.[0].x)",
        "[10,20,30]",
        "11\n",
        "",
        0,
    ),
    ("map({x: .}) | .[0].x", "[]", "null\n", "", 0),
    (
        r#"map(if . == 2 then error("e") else {x: .} end) | .[0].x"#,
        "[1,2,3]",
        "",
        "jq: error (at <stdin>:0): e\n",
        5,
    ),
    (
        r#"map(if . == 2 then error("e") else . end) | .[0].x"#,
        "[1,2,3]",
        "",
        "jq: error (at <stdin>:0): e\n",
        5,
    ),
    (
        "map(.) | .[0].x",
        "[1,2,3]",
        "",
        "jq: error (at <stdin>:0): Cannot index number with string \"x\"\n",
        5,
    ),
    (
        "map(debug) | .[0].x",
        r#"[{"x":1},{"x":2}]"#,
        "1\n",
        "[\"DEBUG:\",{\"x\":1}]\n[\"DEBUG:\",{\"x\":2}]\n",
        0,
    ),
    // 5. Owned-value input (`owned_top`)
    ("[range(5)] | map(d(0)) | length", "null", "5\n", "", 0),
    ("[range(5)] | map(d(0) + 1) | add", "null", "15\n", "", 0),
    ("[range(5)] | map(. + 1) | .[2]", "null", "3\n", "", 0),
    ("[range(5)] | map(. + 1) | .[-2]", "null", "4\n", "", 0),
    ("[range(5)] | (map(. + 1)) | length", "null", "5\n", "", 0),
    (
        "[range(5)] | map({x: (. + 1)}) | .[1].x",
        "null",
        "2\n",
        "",
        0,
    ),
    (
        "5 | map(. + 1) | length",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        "5 | map(. + 1) | add",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        "5 | map(. + 1) | .[2]",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        "5 | map(. + 1) | .[-2]",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        r#"[1,"a",3] | map(if . == 3 then error("x") else . end) | add"#,
        "null",
        "",
        "jq: error (at <stdin>:0): x\n",
        5,
    ),
];

#[test]
fn extended_map_fold_matches_jq_1_7_1_8571() -> Result<()> {
    for (program, input, stdout, stderr, exit) in ROWS {
        let want = ((*stdout).to_string(), (*stderr).to_string(), *exit);
        let (over_file, taken) = run_over_file(program, input)?;
        assert_eq!(over_file, want, "machine over a file: {program} on {input}");
        assert!(taken, "the machine did not take {program}");
        let with_def = format!("{DEF}{program}");
        let over_stdin = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(over_stdin, want, "machine over stdin: {program} on {input}");
    }
    Ok(())
}

#[test]
fn extended_map_fold_large_document_preserves_late_errors_and_answers_8571() -> Result<()> {
    let n = 10_000usize;
    let clean = format!(
        "[{}]",
        (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    let mut bad_items: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    bad_items[n - 1] = String::from("\"x\"");
    let bad = format!("[{}]", bad_items.join(","));

    let sum_plus_one = (n * (n + 1) / 2).to_string();
    for (program, input, stdout, stderr, exit) in [
        (
            "map(. + 1) | add",
            clean.as_str(),
            format!("{sum_plus_one}\n"),
            String::new(),
            0,
        ),
        (
            "map(. + 1) | .[5]",
            clean.as_str(),
            "6\n".to_string(),
            String::new(),
            0,
        ),
        (
            "map(. + 1) | .[-3]",
            clean.as_str(),
            format!("{}\n", n - 2),
            String::new(),
            0,
        ),
        (
            "(map(. + 1)) | length",
            clean.as_str(),
            format!("{n}\n"),
            String::new(),
            0,
        ),
        (
            "map({x: (. + 1)}) | .[0].x",
            clean.as_str(),
            "1\n".to_string(),
            String::new(),
            0,
        ),
        (
            "map(. + 1) | .[5]",
            bad.as_str(),
            String::new(),
            "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n".to_string(),
            5,
        ),
        (
            "map(. + 1) | .[-3]",
            bad.as_str(),
            String::new(),
            "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n".to_string(),
            5,
        ),
        (
            "(map(. + 1)) | .[0]",
            bad.as_str(),
            String::new(),
            "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n".to_string(),
            5,
        ),
        (
            "map({x: (. + 1)}) | .[0].x",
            bad.as_str(),
            String::new(),
            "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n".to_string(),
            5,
        ),
        (
            "map(if . == \"x\" then error(\"late\") else . end) | add",
            bad.as_str(),
            String::new(),
            "jq: error (at <stdin>:0): late\n".to_string(),
            5,
        ),
    ] {
        let want = (stdout, stderr, exit);
        let (got, taken) = run_over_file(program, input)?;
        assert!(taken, "the machine did not take {program}");
        assert_eq!(got, want, "{program}");
    }
    Ok(())
}
