//! #8368: negating an input zero (`0` / `0.0`) follows jq 1.8.2, matching #7453.
//!
//! jq 1.7.1's `_negate` converts its operand to a double, so negating an input `0` or `0.0` prints
//! `-0`. jq 1.8.0 ("Preserve numerical precision on unary negation", jqlang/jq#3242, fixing
//! jqlang/jq#2704) negates a literal's decimal instead, and `decNumberMinus` (`0 - x`) negates a
//! zero to positive zero with its spelling kept: `0` negates to `0` and `0.0` to `0.0`.
//!
//! #7453 adopted jq 1.8.2's literal negation, and #8368 ledgers the input-zero rows beside it
//! (`comparison/jq/divergences/syntax/man-number-literal-input-neg-zero.toml`). Each row below
//! pins jq 1.8.2's answer (captured in #8368 from Homebrew jq 1.8.2; jq 1.7.1 prints `-0` / `[-0]`)
//! across the plain route, the shipped evaluators, the call machine (both value and document-node
//! routes), and path mode.

use anyhow::Result;

use super::i8310::{check, Row};
use super::i8475::PATH_MODE_PREFIX;
use crate::run_jq_full;

/// The four issue rows pinned at their jq 1.8.2 answers.
/// jq 1.7.1 answers `-0`, `-0`, `-0`, and `[-0]`.
const ROWS: &[Row<'_>] = &[
    ("-.a", r#"{"a":0.0}"#, "0.0\n", "", 0),
    ("-.a", r#"{"a":0}"#, "0\n", "", 0),
    ("-.", "0", "0\n", "", 0),
    ("map(-.)", "[0]", "[0]\n", "", 0),
];

#[test]
fn negate_input_zero_follows_jq_1_8_2_8368() -> Result<()> {
    check(ROWS)?;
    for &(program, stdin, want_out, want_err, want_code) in ROWS {
        let prefixed = format!("{PATH_MODE_PREFIX}{program}");
        let (out, err, code) = run_jq_full(&["-c", &prefixed], Some(stdin))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want_out, want_err, want_code),
            "path mode: {program} on {stdin}"
        );
    }
    Ok(())
}
