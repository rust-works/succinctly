//! #8386: a parenthesised chain after a collected `[.[]]` whose head is `.[n]` or `last` ran its
//! rest a stage at a time, so a `debug` or `stderr` past a generator fired for every output of the
//! generator before the next stage ran, and for outputs jq never reaches before its error:
//! `[[.[]] | (.[1] | (.[], 5) | debug | .[])]` printed `["DEBUG:",3]`, `["DEBUG:",4]` and
//! `["DEBUG:",5]` where jq 1.7.1 prints only `["DEBUG:",3]`. It is the lazy-sequence sibling of
//! #8375. The rest now streams as jq's does when a stage before its last may answer more than once.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` and the
//! input on stdin without a trailing newline; jq answers the same through `-n` and `input`, through
//! `-s`, and with a recursive `def` in scope. Each row runs over all of those, and on the shipped
//! evaluators with the `def`.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` the program never calls: its presence is what hands the program to the
/// call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const INPUT: &str = r#"{"a":[1,2],"b":[3,4]}"#;

/// `(program, stdout, stderr, exit)`.
const ROWS: &[(&str, &str, &str, i32)] = &[
        // The #8386 shapes: an `.[n]` (any n) or `last` head, collected.
        (
            "[[.[]] | (.[1] | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",3]\njq: error (at <stdin>:0): Cannot iterate over number (3)\n",
            5,
        ),
        (
            "[[.[]] | (.[0] | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            "[[.[]] | (.[-1] | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",3]\njq: error (at <stdin>:0): Cannot iterate over number (3)\n",
            5,
        ),
        (
            r#"[[.[]] | (last | (., ("B"|stderr)) | (., error("x")))]"#,
            "",
            "jq: error (at <stdin>:0): x\n",
            5,
        ),
        (
            r#"[[.[]] | (last | .[] | ("S"|stderr), . | debug)]"#,
            "[\"S\",3,\"S\",4]\n",
            "S[\"DEBUG:\",\"S\"]\n[\"DEBUG:\",3]\nS[\"DEBUG:\",\"S\"]\n[\"DEBUG:\",4]\n",
            0,
        ),
        (
            "[[.[]] | (.[0] | (.[], 5) | debug)]",
            "[1,2,5]\n",
            "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",5]\n",
            0,
        ),
        (
            "[[.[]] | (.[1] | .[] | debug | error)]",
            "",
            "[\"DEBUG:\",3]\njq: error (at <stdin>:0) (not a string): 3\n",
            5,
        ),
        // Already in jq's order, and kept there: a slice or `first` head, `map(f)`, under `?`,
        // and streamed by `first`.
        (
            "[[.[]] | (.[0:1] | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",[1,2]]\n[\"DEBUG:\",5]\njq: error (at <stdin>:0): Cannot iterate over number (5)\n",
            5,
        ),
        (
            "[[.[]] | (first | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            "[map(.) | (.[1] | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",3]\njq: error (at <stdin>:0): Cannot iterate over number (3)\n",
            5,
        ),
        (
            "[[.[]] | (.[1] | (.[], 5) | debug | .[])?]",
            "[]\n",
            "[\"DEBUG:\",3]\n",
            0,
        ),
        (
            "[first([.[]] | (last | (.[], 5) | debug | .[]))]",
            "",
            "[\"DEBUG:\",3]\njq: error (at <stdin>:0): Cannot iterate over number (3)\n",
            5,
        ),
];

#[test]
fn a_chain_after_an_indexed_lazy_sequence_fires_its_effects_in_jq_order_8386() -> Result<()> {
    for &(program, stdout, stderr, code) in ROWS {
        let want = (stdout.to_string(), stderr.to_string(), code);
        for program in [program.to_string(), format!("{DEF}{program}")] {
            let args = ["-c", program.as_str()];
            assert_eq!(run_jq_full(&args, Some(INPUT))?, want, "stdin: {program}");
            let read = format!("input | {program}");
            let n_args = ["-nc", read.as_str()];
            assert_eq!(
                run_jq_full(&n_args, Some(INPUT))?,
                want,
                "-n input: {program}"
            );
            let slurped = format!(".[0] | {program}");
            let s_args = ["-sc", slurped.as_str()];
            assert_eq!(run_jq_full(&s_args, Some(INPUT))?, want, "-s: {program}");
            if program.starts_with("def") {
                assert_eq!(
                    run_jq_shipped(&args, Some(INPUT))?,
                    want,
                    "shipped: {program}"
                );
            }
        }
    }
    Ok(())
}
