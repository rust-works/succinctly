//! #8003: in yq v4.53.3 (`pkg/yqlib/operation.go`, folded right by `expression_postfix.go`),
//! `=`, `|=`, `+=`, `-=`, comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`) and metadata assignments
//! (`line_comment`/`head_comment`/`foot_comment`/`comments`/`tag`/`style`/`anchor`/`alias` `=`/`|=`)
//! share precedence 40 with `as` and associate to the right, while `ireduce` sits at precedence 35
//! and `*=` (`MULTIPLY_ASSIGN`) sits at precedence 42 alongside `+ - * / % //`.
//!
//! Therefore:
//! - `A OP B as $x ireduce (...)` parses with `OP` (the leftmost precedence-40 operator) as
//!   `ireduce`'s left operand, and `reduceOperator` raises
//!   `Error: reduce must be given a variables assignment, got <OP> instead` before evaluating LHS,
//!   INIT or UPDATE.
//! - `A OP B as $x | ...` parses with `B as $x` as `OP`'s right operand (not directly under `|`),
//!   and `assignVariableOperator` raises ``Error: must use variable with a pipe, e.g. `exp as $x | ...` ``
//!   whenever `OP` evaluates its right side.
//! - `*=` binds tighter than `as`, so `.[0] *= .[] as $x ireduce (0; .)` and
//!   `.[0] *= .[1] as $x | $x` still group `(.[0] *= ...)` on the left of `as`.
//! - Parenthesised forms (`A = (B as $x ireduce (...))`, `A = (B as $x | ...)`, `(A = B) as $x ...`)
//!   and jq mode keep their existing behavior.
//!
//! Every expected result was captured live from Homebrew `yq` v4.53.3 and `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

const INPUT: &str = "[1,2]\n";
const JSON: &[&str] = &["-o", "json", "-I0"];
const AS_NEEDS_PIPE_ERROR: &str = "Error: must use variable with a pipe, e.g. `exp as $x | ...`";

/// `(filter, yq op name)` where yq v4.53.3 raises
/// `Error: reduce must be given a variables assignment, got <OP> instead`, exit code 1, no stdout.
const IREDUCE_NON_VAR_LHS_ROWS: &[(&str, &str)] = &[
    // Every precedence-40 assignment operator.
    (".[0] = .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] |= .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] += .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
    (".[0] -= .[] as $x ireduce (0; .)", "SUBTRACT_ASSIGN"),
    ("(.[0] | key) = .[] as $x ireduce (0; .)", "ASSIGN"),
    ("(.[0] | key) |= .[] as $x ireduce (0; .)", "ASSIGN"),
    ("(.[0] // .[1]) = .[] as $x ireduce (0; .)", "ASSIGN"),
    ("(.[0] // .[1]) |= .[] as $x ireduce (0; .)", "ASSIGN"),
    ("(.[0] // .[1]) += .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
    // Every precedence-40 comparison operator.
    (".[0] == .[] as $x ireduce (0; .)", "EQUALS"),
    (".[0] != .[] as $x ireduce (0; .)", "NOT_EQUALS"),
    (".[0] < .[] as $x ireduce (0; .)", "COMPARE"),
    (".[0] <= .[] as $x ireduce (0; .)", "COMPARE"),
    (".[0] > .[] as $x ireduce (0; .)", "COMPARE"),
    (".[0] >= .[] as $x ireduce (0; .)", "COMPARE"),
    // Every precedence-40 metadata assignment operator (`=` and `|=`).
    (
        ".[0] line_comment = .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (
        ".[0] head_comment = .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (
        ".[0] foot_comment = .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (".[0] comments = .[] as $x ireduce (0; .)", "ASSIGN_COMMENT"),
    (
        ".[0] line_comment |= .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (
        ".[0] head_comment |= .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (
        ".[0] foot_comment |= .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (
        ".[0] comments |= .[] as $x ireduce (0; .)",
        "ASSIGN_COMMENT",
    ),
    (".[0] tag = .[] as $x ireduce (0; .)", "ASSIGN_TAG"),
    (".[0] tag |= .[] as $x ireduce (0; .)", "ASSIGN_TAG"),
    (".[0] style = .[] as $x ireduce (0; .)", "ASSIGN_STYLE"),
    (".[0] style |= .[] as $x ireduce (0; .)", "ASSIGN_STYLE"),
    (".[0] anchor = .[] as $x ireduce (0; .)", "ASSIGN_ANCHOR"),
    (".[0] anchor |= .[] as $x ireduce (0; .)", "ASSIGN_ANCHOR"),
    (".[0] alias = .[] as $x ireduce (0; .)", "ASSIGN_ALIAS"),
    (".[0] alias |= .[] as $x ireduce (0; .)", "ASSIGN_ALIAS"),
    // Chained precedence-40 operators associate right: the leftmost operator sits at the top.
    (".[0] = .[1] = .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] = .[1] += .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] += .[1] = .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
    (".[0] == .[1] = .[] as $x ireduce (0; .)", "EQUALS"),
    (".[0] = .[1] == .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] < .[1] == .[] as $x ireduce (0; .)", "COMPARE"),
    (".[0] == .[1] < .[] as $x ireduce (0; .)", "EQUALS"),
    (".[0] tag = .[1] = .[] as $x ireduce (0; .)", "ASSIGN_TAG"),
    (".[0] = .[1] tag = .[] as $x ireduce (0; .)", "ASSIGN"),
    (
        ".[0] |= .[1] line_comment = .[] as $x ireduce (0; .)",
        "ASSIGN",
    ),
    // Mixed with precedence-42 `*=` / `+` / `//`: the precedence-40 operator is still outermost.
    (".[0] *= .[1] = .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] = .[1] *= .[] as $x ireduce (0; .)", "ASSIGN"),
    ("1 + 2 = 3 as $x ireduce (0; .)", "ASSIGN"),
    (".[0] // .[1] = .[] as $x ireduce (0; .)", "ASSIGN"),
    // LHS check runs before RHS block check, INIT, UPDATE, or LHS/RHS errors.
    (".[0] = .[] as $x ireduce (0, 1; .)", "ASSIGN"),
    (".[0] = .[] as $x ireduce (0)", "ASSIGN"),
    (".[0] = .[] as $x ireduce (0; .; .)", "ASSIGN"),
    (".[0] = .[] as $x ireduce (0; $nope)", "ASSIGN"),
    (
        ".[0] = .[] as $x ireduce (error(\"i\"); error(\"u\"))",
        "ASSIGN",
    ),
    ("error(\"lhs\") = .[] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] = error(\"rhs\") as $x ireduce (0; .)", "ASSIGN"),
    (".[0] = [] as $x ireduce (0; .)", "ASSIGN"),
    (".[0] = .[1] as $a as $b ireduce (0; .)", "ASSIGN"),
    (".[0] = .[] as [$a] ireduce (0; .)", "ASSIGN"),
    (".[0] = 1 ireduce (0; .)", "ASSIGN"),
    // Fires over empty contexts and discards preceding union outputs, wherever the fold sits.
    (
        ".[] | select(false) | (.[0] = .[] as $x ireduce (0; .))",
        "ASSIGN",
    ),
    (
        ".[] |= (select(. == 5) | .[0] = .[] as $x ireduce (0; .))",
        "ASSIGN",
    ),
    ("1, (.[0] = .[] as $x ireduce (0; .))", "ASSIGN"),
    (".[0] = .[] as $x ireduce (0; .), 99", "ASSIGN"),
    (".[0] = .[] as $x ireduce (0; .) | 5", "ASSIGN"),
    ("[.[0] = .[] as $x ireduce (0; .)]", "ASSIGN"),
    ("{\"a\": .[0] = .[] as $x ireduce (0; .)}", "ASSIGN"),
];

#[test]
fn a_precedence_forty_op_before_as_ireduce_raises_8003() -> Result<()> {
    for &(filter, op_name) in IREDUCE_NON_VAR_LHS_ROWS {
        let expected =
            format!("Error: reduce must be given a variables assignment, got {op_name} instead");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, JSON)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", expected.as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// The same error across `-n`, empty input, multi-doc, `--eval-all`, `with_entries`, and
/// `--jq-extensions`.
#[test]
fn the_ireduce_lhs_error_on_every_route_8003() -> Result<()> {
    let filter = ".[0] = .[] as $x ireduce (0; .)";
    let expected = "Error: reduce must be given a variables assignment, got ASSIGN instead";
    let docs = "[1]\n---\n[2]\n";
    for (flt, input, args) in [
        (filter, INPUT, &["-n"][..]),
        (filter, "", &[][..]),
        (filter, docs, &[][..]),
        (filter, docs, &["--eval-all"][..]),
        (filter, INPUT, &["--jq-extensions"][..]),
        (
            ".a | with_entries(select(false) | .value = .[] as $x ireduce (0; .))",
            "a: {p: 1}\n",
            JSON,
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(flt, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", expected, 1),
            "{flt} {args:?} on {input:?}"
        );
    }
    Ok(())
}

/// Non-fold `as` on the right of any precedence-40 operator parses as `A OP (B as $x)`, so yq
/// raises ``must use variable with a pipe, e.g. `exp as $x | ...` `` when `OP` evaluates its right
/// side.
const NON_FOLD_AS_ERROR_ROWS: &[&str] = &[
    ".[0] = .[1] as $x | $x",
    ".[0] = .[1] as $x | .",
    ".[0] |= .[1] as $x | $x",
    ".[0] += .[1] as $x | $x",
    ".[0] -= .[1] as $x | $x",
    ".[0] == .[1] as $x | $x",
    ".[0] != .[1] as $x | $x",
    ".[0] < .[1] as $x | $x",
    ".[0] <= .[1] as $x | $x",
    ".[0] > .[1] as $x | $x",
    ".[0] >= .[1] as $x | $x",
    ".[0] line_comment = \"a\" as $x | $x",
    ".[0] line_comment |= \"a\" as $x | $x",
    ".[0] head_comment = \"a\" as $x | $x",
    ".[0] head_comment |= \"a\" as $x | $x",
    ".[0] foot_comment = \"a\" as $x | $x",
    ".[0] foot_comment |= \"a\" as $x | $x",
    ".[0] comments = \"a\" as $x | $x",
    ".[0] comments |= \"a\" as $x | $x",
    ".[0] tag = \"!!str\" as $x | $x",
    ".[0] tag |= \"!!str\" as $x | $x",
    ".[0] style = \"double\" as $x | $x",
    ".[0] style |= \"double\" as $x | $x",
    ".[0] anchor = \"a\" as $x | $x",
    ".[0] anchor |= \"a\" as $x | $x",
    ".[0] alias = \"a\" as $x | $x",
    ".[0] alias |= \"a\" as $x | $x",
    // Chained precedence-40 RHS on metadata assignments (`=` and `|=`).
    ".[0] line_comment = \"a\" == \"b\" as $x | $x",
    ".[0] head_comment = \"a\" == \"b\" as $x | $x",
    ".[0] foot_comment = \"a\" == \"b\" as $x | $x",
    ".[0] comments = \"a\" == \"b\" as $x | $x",
    ".[0] tag = \"!!str\" == \"a\" as $x | $x",
    ".[0] style = \"double\" == \"a\" as $x | $x",
    ".[0] anchor = \"a\" == \"b\" as $x | $x",
    ".[0] alias = \"a\" == \"b\" as $x | $x",
    ".[0] line_comment = .[1] = \"a\" as $x | $x",
    ".[0] tag = .[1] = \"a\" as $x | $x",
    ".[0] line_comment |= \"a\" == \"b\" as $x | $x",
    ".[0] tag |= \"!!str\" == \"a\" as $x | $x",
    ".[0] = .[1] = 9 as $x | $x",
    ".[0] = .[1] as $a as $b | $a",
    ".[0] = 1 as $x = 2",
    ".[0] = 1 as $x + 2",
    ".[0] = .[1] as $x",
    ".[0] = error(\"rhs\") as $x | $x",
    "select(false) == 1 as $x | $x",
    "select(false) line_comment = \"a\" as $x | $x",
    "select(false) head_comment = \"a\" as $x | $x",
    "select(false) foot_comment = \"a\" as $x | $x",
    "select(false) comments = \"a\" as $x | $x",
    "select(false) tag = \"!!str\" as $x | $x",
    "select(false) style = \"a\" as $x | $x",
    "select(false) anchor = \"a\" as $x | $x",
    "select(false) alias = \"a\" as $x | $x",
    // Non-comment metadata `=` evaluates RHS before LHS in yq v4.53.3.
    "error(\"lhs\") tag = \"a\" as $x | $x",
    "error(\"lhs\") style = \"a\" as $x | $x",
    "error(\"lhs\") anchor = \"a\" as $x | $x",
    "error(\"lhs\") alias = \"a\" as $x | $x",
    // Re-emits behind an empty context (`select(false)`).
    ".[] | select(false) | (.[0] tag = \"!!str\" as $x | $x)",
    ".[] | select(false) | (.[0] line_comment = \"a\" as $x | $x)",
    ".[0] = .[1] as $x | $x | . + 1",
    ". | .[0] = .[1] as $x | $x",
    ".x = 1 as $y | {($y): 1}",
];

#[test]
fn non_fold_as_after_precedence_forty_op_raises_8003() -> Result<()> {
    for filter in NON_FOLD_AS_ERROR_ROWS {
        let input = if filter.starts_with(".x") {
            "m: {a: 1}\n"
        } else {
            INPUT
        };
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", AS_NEEDS_PIPE_ERROR, 1),
            "{filter}"
        );
    }
    // Across `-n`, empty input, multi-doc, and `--eval-all`.
    let docs = "[1,2]\n---\n[3,4]\n";
    for (filter, input, args) in [
        (".[0] = 1 as $x | $x", "", &["-n"][..]),
        (".[0] = 1 as $x | $x", "", &[][..]),
        (".[0] = .[1] as $x | $x", docs, &[][..]),
        (".[0] = .[1] as $x | $x", docs, &["--eval-all"][..]),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", AS_NEEDS_PIPE_ERROR, 1),
            "{filter} {args:?} on {input:?}"
        );
    }
    // LHS error runs before RHS `as` error on `=`, comment `=`, all metadata `|=`, and when a
    // non-comment metadata `=`'s RHS yields nothing (`select(false) = ...`).
    for filter in [
        "error(\"lhs\") = 1 as $x | $x",
        "error(\"lhs\") line_comment = \"a\" as $x | $x",
        "error(\"lhs\") head_comment = \"a\" as $x | $x",
        "error(\"lhs\") foot_comment = \"a\" as $x | $x",
        "error(\"lhs\") comments = \"a\" as $x | $x",
        "error(\"lhs\") line_comment |= \"a\" as $x | $x",
        "error(\"lhs\") head_comment |= \"a\" as $x | $x",
        "error(\"lhs\") foot_comment |= \"a\" as $x | $x",
        "error(\"lhs\") comments |= \"a\" as $x | $x",
        "error(\"lhs\") tag |= \"a\" as $x | $x",
        "error(\"lhs\") style |= \"a\" as $x | $x",
        "error(\"lhs\") anchor |= \"a\" as $x | $x",
        "error(\"lhs\") alias |= \"a\" as $x | $x",
        "error(\"lhs\") tag = select(false) = \"a\" as $x | $x",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, JSON)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: lhs", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Undefined function calls inside discarded subexpressions of a malformed precedence-40 `ireduce`
/// or nested `as` are still rejected by the resolver (even behind a short-circuited `false and`),
/// matching yq v4.53.3's compile-time lexer rejection.
#[test]
fn undefined_functions_in_discarded_subexprs_still_raise_8003() -> Result<()> {
    for filter in [
        "false and (.[0] = .[] as $x ireduce (0; nope))",
        "false and (.[0] = .[] as $x ireduce (nope; .))",
        "false and (.[0] = nope as $x | $x)",
        "false and (.[0] = 1 as nope | $x)",
        "nope = .[] as $x ireduce (0; .)",
        "false and (nope = .[] as $x ireduce (0; .))",
        "false and (nope line_comment = \"a\" as $x | $x)",
        "false and (nope tag = \"!!str\" as $x | $x)",
        "false and (nope line_comment |= \"a\" as $x | $x)",
        "false and (nope tag |= \"!!str\" as $x | $x)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, JSON)?;
        assert_eq!(
            (stdout.as_str(), stderr.lines().next(), code),
            ("", Some("Error: nope/0 is not defined"), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// `(filter, input, expected stdout)` that yq v4.53.3 answers with exit code 0:
/// - `*=` sits at precedence 42 (tighter than `as`, `==`, `=`), so it still binds before `as`
/// - parenthesised folds and bindings
/// - higher- and lower-precedence operators (`+`, `//`, `and`, `or`, `|`, `,`)
/// - short-circuited / unevaluated branches where the operator never runs
const ACCEPTED_ROWS: &[(&str, &str, &str)] = &[
    // `*=` is precedence 42 (`MULTIPLY_ASSIGN`): tighter than `as` and `==`.
    (".[0] *= .[] as $x ireduce (0; .)", INPUT, "0\n"),
    (".[0] *=+ .[] as $x ireduce (0; .)", INPUT, "0\n"),
    (".[0] *=d .[] as $x ireduce (0; .)", INPUT, "0\n"),
    (".[0] *=c .[] as $x ireduce (0; .)", INPUT, "0\n"),
    (".[0] *=n .[] as $x ireduce (0; .)", INPUT, "0\n"),
    (".[0] *=? .[] as $x ireduce (0; .)", INPUT, "0\n"),
    (".[0] *= .[] as $x ireduce (0; . + 1)", INPUT, "1\n"),
    (".[0] *= .[1] as $x | $x", INPUT, "[2,2]\n"),
    (".[0] *= .[1] == 2", INPUT, "false\n"),
    (".[0] *= .[1] + 5", INPUT, "[7,2]\n"),
    // Parenthesised folds and bindings.
    (".[0] = (.[] as $x ireduce (0; . + $x))", INPUT, "[3,2]\n"),
    (".[0] |= (.[] as $x ireduce (0; . + $x))", INPUT, "[0,2]\n"),
    (".[0] += (.[] as $x ireduce (0; . + $x))", INPUT, "[4,2]\n"),
    (".[0] -= (.[] as $x ireduce (0; . + $x))", INPUT, "[-2,2]\n"),
    (".[0] *= (.[] as $x ireduce (0; . + $x))", INPUT, "[3,2]\n"),
    (".[0] == (.[] as $x ireduce (0; . + $x))", INPUT, "false\n"),
    ("(.[0] = 1) as $x ireduce (0; .)", INPUT, "0\n"),
    ("(.[0] = 1) as $x | $x", INPUT, "[1,2]\n"),
    (".[0] = (.[1] as $x | $x)", INPUT, "[2,2]\n"),
    (".[0] |= (.[1] as $x | $x)", INPUT, "[1,2]\n"),
    // Higher- and lower-precedence operators keep their yq grouping.
    ("1 + 2 as $x ireduce (0; . + $x)", INPUT, "3\n"),
    ("1 // 2 as $x ireduce (0; . + $x)", INPUT, "1\n"),
    ("1 and 2 as $x ireduce (0; . + $x)", INPUT, "true\n"),
    ("1 or 2 as $x ireduce (0; . + $x)", INPUT, "true\n"),
    ("1 | 2 as $x ireduce (0; . + $x)", INPUT, "2\n"),
    ("1, 2 as $x ireduce (0; . + $x)", INPUT, "1\n2\n"),
    // Short-circuited or empty-target branches do not evaluate the error.
    (
        "false and (.[0] = .[] as $x ireduce (0; .))",
        INPUT,
        "false\n",
    ),
    ("true or (.[0] = .[] as $x ireduce (0; .))", INPUT, "true\n"),
    (
        "(select(false) | .[0]) |= (.[0] = .[] as $x ireduce (0; .))",
        INPUT,
        "[1,2]\n",
    ),
    (
        "(select(false)) = (.[1] = .[] as $x ireduce (0; .))",
        INPUT,
        "[1,2]\n",
    ),
    (
        "with_entries(.value = .[] as $x ireduce (0; .))",
        "{}\n",
        "{}\n",
    ),
    ("false and (.[0] = .[1] as $x | $x)", INPUT, "false\n"),
    ("true or (.[0] = .[1] as $x | $x)", INPUT, "true\n"),
    ("select(false) = 1 as $x | $x", INPUT, ""),
    ("select(false) = 1 as $x | 5", INPUT, "5\n"),
    ("select(false) |= 1 as $x | $x", INPUT, ""),
    ("select(false) += 1 as $x | $x", INPUT, ""),
    ("select(false) -= 1 as $x | $x", INPUT, ""),
    ("select(false) line_comment |= \"a\" as $x | $x", INPUT, ""),
    ("select(false) head_comment |= \"a\" as $x | $x", INPUT, ""),
    ("select(false) foot_comment |= \"a\" as $x | $x", INPUT, ""),
    ("select(false) comments |= \"a\" as $x | $x", INPUT, ""),
    ("select(false) tag |= \"!!str\" as $x | $x", INPUT, ""),
    ("select(false) style |= \"a\" as $x | $x", INPUT, ""),
    ("select(false) anchor |= \"a\" as $x | $x", INPUT, ""),
    ("select(false) alias |= \"a\" as $x | $x", INPUT, ""),
    (
        ".[0] line_comment = select(false) = \"a\" as $x | $x",
        INPUT,
        "",
    ),
    (".[0] tag = select(false) = \"a\" as $x | $x", INPUT, ""),
];

#[test]
fn valid_forms_and_short_circuits_still_succeed_8003() -> Result<()> {
    for &(filter, input, expected) in ACCEPTED_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(stdout, expected, "{filter}");
    }
    // A chained comparison without `as` on a metadata assignment's RHS still writes the metadata.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".[0] line_comment = \"a\" == \"b\"", INPUT, &[])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "[1, # false\n  2]\n");
    Ok(())
}

/// jq 1.7.1 binds `as` at the Term level and has no `ireduce`; jq mode is completely unchanged.
#[test]
fn jq_mode_is_unchanged_8003() -> Result<()> {
    for (filter, expected) in [
        (".[0] = .[1] as $x | $x", "[2,2]\n"),
        (".[0] = .[1] as $x | .", "[[1,2],2]\n"),
        (".[0] += .[1] as $x | $x", "[3,2]\n"),
        (".[0] -= .[1] as $x | $x", "[-1,2]\n"),
        (".[0] *= .[1] as $x | $x", "[2,2]\n"),
        (".[0] /= .[1] as $x | $x", "[0.5,2]\n"),
        (".[0] %= .[1] as $x | $x", "[1,2]\n"),
        (".[0] //= .[1] as $x | $x", "[1,2]\n"),
        (".[0] = (.[1] as $x | $x)", "[2,2]\n"),
        (".[0] = reduce .[] as $x (0; . + $x)", "[3,2]\n"),
        (".[0] += reduce .[] as $x (0; . + $x)", "[4,2]\n"),
        (".[0] = foreach .[] as $x (0; . + $x)", "[1,2]\n[3,2]\n"),
        ("1 == 2 as $x | $x", "false\n"),
        ("1 < 2 as $x | $x", "true\n"),
        ("1 + 2 as $x | $x", "3\n"),
        ("1 // 2 as $x | $x", "1\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, INPUT, &["-c"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    // `reduce` under `--jq-extensions` in yq mode is also unchanged.
    let (stdout, code) = run_yq_stdin(
        ".[0] = reduce .[] as $x (0; . + $x)",
        INPUT,
        &["--jq-extensions", "-o", "json", "-I0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("[3,2]\n", 0));
    Ok(())
}
