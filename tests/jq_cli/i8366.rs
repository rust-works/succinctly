//! #8366: `length` of a number literal keeps its digits and spelling, following jq 1.8.2
//! (jqlang/jq#3275, #7534; ledgered as `syntax:man-number-literal-doc-length` under
//! `newer-than-primary`). jq 1.7.1 takes `fabs` of the double (`[1.5,1,1000,1e+20]`), while
//! jq 1.8.2 and succinctly keep the literal (`[1.50,1.0,1E+3,100000000000000000001]`).
//!
//! Pinned across both shipped/plain and call-machine `def` routes, over stdin document, `-n`
//! program literal, `-n` with `input`, `-s`, and `--argjson`.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` the program never calls: its presence hands the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const INPUT: &str = "[-1.50,1.0,1e3,100000000000000000001]";
const WANT: &str = "[1.50,1.0,1E+3,100000000000000000001]\n";

#[test]
fn length_of_number_literals_keeps_spelling_as_jq_1_8_2_does_8366() -> Result<()> {
    let want = (WANT.to_string(), String::new(), 0);

    for prefix in ["", DEF] {
        // Document stdin route.
        let program = format!("{prefix}map(length)");
        let args = ["-c", program.as_str()];
        assert_eq!(run_jq_full(&args, Some(INPUT))?, want, "stdin: {program}");
        assert_eq!(
            run_jq_shipped(&args, Some(INPUT))?,
            want,
            "shipped stdin: {program}"
        );

        // Program literal (`-nc`) route.
        let literal_program = format!("{prefix}{INPUT} | map(length)");
        let literal_args = ["-nc", literal_program.as_str()];
        assert_eq!(
            run_jq_full(&literal_args, Some(""))?,
            want,
            "literal: {literal_program}"
        );
        assert_eq!(
            run_jq_shipped(&literal_args, Some(""))?,
            want,
            "shipped literal: {literal_program}"
        );

        // `-n` with `input` route.
        let input_program = format!("{prefix}input | map(length)");
        let input_args = ["-nc", input_program.as_str()];
        assert_eq!(
            run_jq_full(&input_args, Some(INPUT))?,
            want,
            "-n input: {input_program}"
        );

        // Slurp (`-sc`) route.
        let slurp_program = format!("{prefix}.[0] | map(length)");
        let slurp_args = ["-sc", slurp_program.as_str()];
        assert_eq!(
            run_jq_full(&slurp_args, Some(INPUT))?,
            want,
            "-s: {slurp_program}"
        );

        // `--argjson` route.
        let argjson_program = format!("{prefix}$x | map(length)");
        let argjson_args = ["-nc", "--argjson", "x", INPUT, argjson_program.as_str()];
        assert_eq!(
            run_jq_full(&argjson_args, Some(""))?,
            want,
            "--argjson: {argjson_program}"
        );
    }

    // Call-machine recursive `def` that actively walks the array and computes `length`.
    let recursive = "def go: if length == 0 then [] else [.[0] | length] + (.[1:] | go) end; go";
    let rec_args = ["-c", recursive];
    assert_eq!(
        run_jq_full(&rec_args, Some(INPUT))?,
        want,
        "call-machine recursive def"
    );
    assert_eq!(
        run_jq_shipped(&rec_args, Some(INPUT))?,
        want,
        "shipped recursive def"
    );

    Ok(())
}
