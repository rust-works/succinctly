//! #8580: the call machine's last-use `Kill` emission for variables whose last read lands inside
//! fused `chain_len` stages (`sort_by`, `group_by`, `reverse`, `map`/`[...]` lazy chains),
//! `Optional` leaves and `constructs`-compiled `Optional(IndexExpr|SliceExpr)`, and `inside(...)`.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` and the
//! same program (with the recursive `def` that routes the program to the call machine).

use anyhow::Result;

use crate::{run_jq_full, spawn_jq_with_env};

/// A recursive `def`: its presence routes the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// Run `succinctly jq -c <DEF><program>` over `input` in a file (a document node) and return
/// `(stdout, stderr, exit_code, call_machine_taken)`.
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

/// `(program, input, stdout, calls_def)`: every expected `stdout` captured from `/usr/bin/jq 1.7.1`
/// with exit status 0 and empty stderr.
const ROWS: &[(&str, &str, &str, bool)] = &[
    // `chain_len`: `map` / `[...]` lazy chains, `sort_by`, `group_by`, `reverse` (`self.kills`
    // and bare `$x` `self.last`).
    (
        "[5,6] as $x | map(. + $x[0]) | length | . + 1",
        "[1,2,3]",
        "4\n",
        false,
    ),
    (
        "[5,6] as $x | sort_by(. + $x[0]) | .[0] | . + 1",
        "[3,1,2]",
        "2\n",
        false,
    ),
    (
        "[5,6] as $x | group_by(. + $x[0]) | length | . + 1",
        "[3,1,2,1]",
        "4\n",
        false,
    ),
    (
        "[5,6] as $x | reverse | map(. + $x[0]) | length | . + 1",
        "[1,2,3]",
        "4\n",
        false,
    ),
    (
        "[5,6] as $x | reverse | ($x | length) | . + 1",
        "[1,2,3]",
        "3\n",
        false,
    ),
    (
        "[5,6] as $x | sort_by(.) | ($x | length) | . + 1",
        "[3,1,2]",
        "3\n",
        false,
    ),
    (
        "[5,6] as $x | group_by(.) | ($x | length) | . + 1",
        "[3,1,2]",
        "3\n",
        false,
    ),
    (
        "[5,6] as $x | map(.) | ($x | length) | . + 1",
        "[1,2,3]",
        "3\n",
        false,
    ),
    (
        "[5,6] as $x | [.[]] | ($x | length) | . + 1",
        "[1,2,3]",
        "3\n",
        false,
    ),
    // `Optional` leaves (`self.last`, `self.kills`, multi-variable, branch dedup, error suppression).
    ("[5,6] as $x | ($x[0])? | . + 1", "[1,2,3]", "6\n", false),
    (
        "[5,6] as $x | ($x[0] + 1)? | . + 1",
        "[1,2,3]",
        "7\n",
        false,
    ),
    ("[5,6] as $x | ($x)? | length", "[1,2,3]", "2\n", false),
    (
        "[5,6] as $x | [10,20] as $y | ($x[0] + $y[0])? | . + 1",
        "[1,2,3]",
        "16\n",
        false,
    ),
    (
        "[5,6] as $x | (if . then $x else $x end)? | length",
        "[1,2,3]",
        "2\n",
        false,
    ),
    (
        "[5,6] as $x | (if . then (.[$x[0] - 5]) else (.[$x[0] - 5]) end)? | . + 1",
        "[1,2,3]",
        "2\n",
        false,
    ),
    ("[5,6] as $x | ($x.foo)? | . + 1", "[1,2,3]", "", false),
    // `Optional(IndexExpr)` and `Optional(SliceExpr)` compiled via `constructs`.
    (
        "[5,6] as $x | $x[0 | d(0)]? | . + 1",
        "[1,2,3]",
        "6\n",
        true,
    ),
    (
        "[5,6] as $x | 1 as $n | $x[0:($n | d(0))]? | length",
        "[1,2,3]",
        "1\n",
        true,
    ),
    (
        r#"[5,6] as $x | $x["bad" | d(0)]? | . + 1"#,
        "[1,2,3]",
        "",
        true,
    ),
    // `inside(...)` leaf and non-leaf `_sp_inside`.
    ("[5,6] as $x | [5] | inside($x)", "[1,2,3]", "true\n", false),
    (
        "[5,6] as $x | [5] | inside($x[0:1])",
        "[1,2,3]",
        "true\n",
        false,
    ),
    (
        "[5,6] as $x | [5] | inside([$x[0 | d(0)]])",
        "[1,2,3]",
        "true\n",
        true,
    ),
    // Sibling-use and fork safety: later reads and sibling comma forks keep `$x` intact.
    (
        "[5,6] as $x | (($x[0])?, $x[0])",
        "[1,2,3]",
        "5\n5\n",
        false,
    ),
    (
        "[5,6] as $x | (($x[0] + 1)?, $x[1])",
        "[1,2,3]",
        "6\n6\n",
        false,
    ),
    (
        "[5,6] as $x | ($x[0])? | . + $x[1]",
        "[1,2,3]",
        "11\n",
        false,
    ),
    ("[5,6] as $x | (($x.foo)?, $x[0])", "[1,2,3]", "5\n", false),
    (
        "[5,6] as $x | ((sort_by(. + $x[0]) | .[0]), $x[0])",
        "[3,1,2]",
        "1\n5\n",
        false,
    ),
    (
        "[5,6] as $x | ((group_by(. + $x[0]) | length), $x[1])",
        "[3,1,2,1]",
        "3\n6\n",
        false,
    ),
    (
        "[5,6] as $x | ((reverse | ($x | length)), ($x | length))",
        "[1,2,3]",
        "2\n2\n",
        false,
    ),
    (
        "[5,6] as $x | ((map(. + $x[0]) | length), ($x | length))",
        "[1,2,3]",
        "3\n2\n",
        false,
    ),
    (
        "[5,6] as $x | (([.[]] | ($x | length)), $x[1])",
        "[1,2,3]",
        "2\n6\n",
        false,
    ),
    (
        "[5,6] as $x | ($x[0 | d(0)]?, $x[1])",
        "[1,2,3]",
        "5\n6\n",
        true,
    ),
    (
        "[5,6] as $x | ($x[0 | d(0)]?) | . + $x[1]",
        "[1,2,3]",
        "11\n",
        true,
    ),
    (
        "[5,6] as $x | (([5] | inside([$x[0 | d(0)]])), $x[1])",
        "[1,2,3]",
        "true\n6\n",
        true,
    ),
];

#[test]
fn last_use_kill_chain_and_optional_matches_jq_8580() -> Result<()> {
    for &(program, input, want_out, calls_def) in ROWS {
        let want = (want_out.to_string(), String::new(), 0);
        let with_def = format!("{DEF}{program}");
        assert_eq!(
            run_jq_full(&["-c", &with_def], Some(input))?,
            want,
            "stdin: {program} on {input}"
        );
        let (got, taken) = run_over_file(program, input)?;
        assert!(taken, "expected call machine to take: {program}");
        assert_eq!(got, want, "file: {program} on {input}");
        if !calls_def {
            assert_eq!(
                run_jq_full(&["-c", program], Some(input))?,
                want,
                "shipped: {program} on {input}"
            );
        }
    }
    Ok(())
}
