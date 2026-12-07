//! #8365: `run_jq_shipped`'s `shipped_evaluate` collected every result other than `Error`, `Halt`,
//! and `Partial` with `GenericResult::collect_owned`, which answers a failing `LazySeq` (such as
//! `map(. / 0)`) as an empty list instead of raising the error. `shipped_evaluate` now collects
//! with `GenericResult::collect_owned_with_escape` and reports every escape (`Error`, `Halt`,
//! `Break`) as `succinctly jq` does.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1-apple, macOS arm64).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

#[test]
fn run_jq_shipped_reports_failing_map_and_lazy_escapes_8365() -> Result<()> {
    let cases = [
        (
            "-c",
            "map(. / 0)",
            Some("[1]"),
            "",
            "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided because the divisor is zero\n",
            5,
        ),
        (
            "-c",
            "map(. / 0)",
            Some("[1]\n"),
            "",
            "jq: error (at <stdin>:1): number (1) and number (0) cannot be divided because the divisor is zero\n",
            5,
        ),
        (
            "-nc",
            "[1] | map(. / 0)",
            None,
            "",
            "jq: error (at <unknown>): number (1) and number (0) cannot be divided because the divisor is zero\n",
            5,
        ),
        (
            "-c",
            "42, map(. / 0), 99",
            Some("[1,2]"),
            "42\n",
            "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided because the divisor is zero\n",
            5,
        ),
        (
            "-c",
            "map(. + 1)",
            Some("[1,\"a\"]"),
            "",
            "jq: error (at <stdin>:0): string (\"a\") and number (1) cannot be added\n",
            5,
        ),
        (
            "-c",
            "map(error(42))",
            Some("[1]"),
            "",
            "jq: error (at <stdin>:0) (not a string): 42\n",
            5,
        ),
        (
            "-c",
            "map(if . == 2 then halt_error(3) else . end)",
            Some("[1,2]"),
            "",
            "2\n",
            3,
        ),
        (
            "-c",
            "map(halt_error(-3))",
            Some("[1]"),
            "",
            "1\n",
            0,
        ),
        ("-c", "map(halt)", Some("[1]"), "", "", 0),
    ];

    for (flag, program, input, stdout, stderr, exit) in cases {
        let args = [flag, program];
        let want = (stdout.to_string(), stderr.to_string(), exit);
        let shipped = run_jq_shipped(&args, input)?;
        assert_eq!(shipped, want, "run_jq_shipped: {args:?} on {input:?}");
        let cli = run_jq_full(&args, input)?;
        assert_eq!(cli, want, "run_jq_full: {args:?} on {input:?}");
    }

    // A halt inside a lazy `map` stops later comma arms (`99` is never emitted), matching jq 1.7.1.
    assert_eq!(
        run_jq_shipped(
            &["-c", "42, map(if . == 2 then halt_error(3) else . end), 99"],
            Some("[1,2]"),
        )?,
        ("42\n".to_string(), "2\n".to_string(), 3),
    );
    Ok(())
}
