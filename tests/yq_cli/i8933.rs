//! #8933: in yq v4.53.3, a dotless bracket traversal on a variable or `env(NAME)` (`$y[k]`,
//! `$y[-5]`, `$y["b"]`, `$y[0][0]`, `$y[$i]`, `$y[error("boom")]`, `($y)[0]`, `($y.b)[.x]`,
//! `env(X)[0]`, `with_dtf("2006"; $y[-5])`) after an empty context evaluates the bracket's index
//! collect against that empty context (producing `[]`, zero keys) and splats its target on read
//! and ignores the write, whereas an explicit pipe (`$y | .[-5]`), a dotted bracket (`$y.[$i]`,
//! `$y.[0]`, `env(X).[0]`), a dot field (`$y.b`, `$y.b[$i]`), a slice (`$y[1:]`), or a non-empty
//! prefix (`.c | $y[-5]`, `.c[] | $y[-5]`) still indexes.
//!
//! Every expected output and exit status below was captured live from pinned yq v4.53.3 and
//! `/usr/bin/jq` 1.7.1.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const ARR2: &str = "a: [1, 2]\nc: [3, 4]\n";
const ARR2_JSON: &str = "{\"a\":[1,2],\"c\":[3,4]}\n";
const MAP: &str = "a: {b: 1, d: 2}\nc: {b: 1}\n";
const MAP_JSON: &str = "{\"a\":{\"b\":1,\"d\":2},\"c\":{\"b\":1}}\n";
const NESTED_ARR: &str = "a: [[10, 20], [30, 40]]\nc: [1]\n";
const NESTED_MAP: &str = "a: {b: {c: 1, e: 2}, d: 3}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

fn run_with_env(filter: &str, doc: &str, vars: &[(&str, &str)]) -> Result<(String, String, i32)> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    cmd.arg("yq").args(JSON).arg(filter);
    for (name, val) in vars {
        cmd.env(name, val);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(doc.as_bytes())?;
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

/// Arrays, chained brackets, dot steps, slices, computed keys, parens, `with_dtf`, and non-empty
/// prefixes.
#[test]
fn empty_context_var_bracket_reads_on_arrays_8933() -> Result<()> {
    let ok_cases: &[(&str, &str, &str)] = &[
        // Issue #8933 core table
        (".a as $y | select(false) | $y[-5]", ARR2, "1\n2\n"),
        (".a as $y | select(false) | $y[0]", ARR2, "1\n2\n"),
        (".a as $y | select(false) | $y[1]", ARR2, "1\n2\n"),
        (".a as $y | select(false) | $y[\"x\"]", ARR2, "1\n2\n"),
        (".a as $y | select(false) | $y[-5]?", ARR2, "1\n2\n"),
        (".a as $y | select(false) | $y | .[0]", ARR2, "1\n"),
        (".a as $y | select(false) | $y.[0]", ARR2, "1\n"),
        // Path / key metadata after empty-context splat
        (
            ".a as $y | select(false) | $y[0] | path",
            ARR2,
            "[\"a\",0]\n[\"a\",1]\n",
        ),
        (".a as $y | select(false) | $y[0] | key", ARR2, "0\n1\n"),
        // Chained brackets and dot steps
        (
            ".a as $y | select(false) | $y[0][0]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            ".a as $y | select(false) | $y[-5][0]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            ".a as $y | select(false) | $y[0][-5]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            ".a as $y | select(false) | $y[0].b",
            "a: [{b: 10}, {b: 20}]\n",
            "10\n20\n",
        ),
        (
            ".a as $y | select(false) | $y[0].b[0]",
            "a: [{b: [1, 2]}, {b: [3, 4]}]\n",
            "1\n3\n",
        ),
        (
            ".a as $y | select(false) | $y[0] | .[0]",
            NESTED_ARR,
            "10\n30\n",
        ),
        // Slices keep slicing; a dotless bracket after a slice splats the slice
        (
            ".a as $y | select(false) | $y[1:]",
            "a: [1, 2, 3]\n",
            "[2,3]\n",
        ),
        (
            ".a as $y | select(false) | $y[0:2][-5]",
            "a: [1, 2, 3]\n",
            "1\n2\n",
        ),
        // Parenthesised variable, dotless chains, and parenthesised once-headed pipes
        (".a as $y | select(false) | ($y)[0]", ARR2, "1\n2\n"),
        (".a as $y | select(false) | ($y)[-5]", ARR2, "1\n2\n"),
        (".a as $y | select(false) | ($y[-5])", ARR2, "1\n2\n"),
        (
            ".a as $y | select(false) | ($y[0])[0]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            ".a as $y | select(false) | $y[][-5]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            ".a as $y | select(false) | $y[-5][]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            ".a as $y | .c[] | ($y.b)[.x]",
            "a: {b: [10, 20, 30]}\nc: [{x: 2}, {x: 0}]\n",
            "30\n",
        ),
        (
            ".a as $y | .c[] | ($y | .b)[.x]",
            "a: {b: [10, 20, 30]}\nc: [{x: 2}, {x: 0}]\n",
            "30\n",
        ),
        (
            ".a as $y | select(false) | ($y.b)[.x]",
            "a: {b: [10, 20, 30]}\nc: [{x: 2}, {x: 0}]\n",
            "10\n20\n30\n",
        ),
        (
            ".a as $y | select(false) | ($y | .b)[.x]",
            "a: {b: [10, 20, 30]}\nc: [{x: 2}, {x: 0}]\n",
            "10\n20\n30\n",
        ),
        (
            ".a as $y | .c[] | ($y.b)[.x]",
            "a: {b: [10, 20, 30]}\nc: []\n",
            "10\n20\n30\n",
        ),
        (
            ".a as $y | select(false) | ($y.b)[0]",
            "a: {b: [10, 20, 30]}\n",
            "10\n20\n30\n",
        ),
        (
            ".a as $y | select(false) | ($y.b)[-5]",
            "a: {b: [10, 20, 30]}\n",
            "10\n20\n30\n",
        ),
        (
            ".a as $y | select(false) | ($y | .b)[-5]",
            "a: {b: [10, 20, 30]}\n",
            "10\n20\n30\n",
        ),
        (
            ".a as $y | .c[] | ($y.b)[0]",
            "a: {b: [10, 20, 30]}\nc: [{x: 2}, {x: 0}]\n",
            "10\n",
        ),
        // Outer grouping with non-empty incoming context indexes `$y`
        (".a as $y | (select(false) | $y)[0]", ARR2, "1\n"),
        // Computed keys over empty context splat without evaluating the key
        (
            "0 as $i | .a as $y | select(false) | $y[$i]",
            "a: [10, 20]\n",
            "10\n20\n",
        ),
        (
            ".a as $y | select(false) | $y[.k]",
            "a: [10, 20]\nk: 0\n",
            "10\n20\n",
        ),
        (
            ".a as $y | select(false) | $y[error(\"boom\")]",
            ARR2,
            "1\n2\n",
        ),
        (".a as $y | select(false) | $y[0, 1]", ARR2, "1\n2\n"),
        (
            "0 as $i | .a as $y | select(false) | $y[$i][0]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            "0 as $i | .a as $y | select(false) | $y[0][$i]",
            NESTED_ARR,
            "10\n20\n30\n40\n",
        ),
        (
            "0 as $i | .a as $y | select(false) | $y[$i].b",
            "a: [{b: 10}, {b: 20}]\n",
            "10\n20\n",
        ),
        // Dotted / post-field dynamic brackets do NOT splat
        (
            "0 as $i | [10, 20] as $y | select(false) | $y.[$i]",
            "a: 1\n",
            "10\n",
        ),
        (
            "0 as $i | {\"b\": [10, 20]} as $y | select(false) | ($y.b[$i], 9)",
            "a: 1\n",
            "10\n9\n",
        ),
        (
            "\"a\" as $k | [select(false) | {\"a\": 1, \"b\": 2}[$k]]",
            "a: 1\n",
            "[1,2]\n",
        ),
        (
            "\"a\" as $k | [select(false) | {\"a\": 1, \"b\": 2}.[$k]]",
            "a: 1\n",
            "[1]\n",
        ),
        (
            "0 as $i | [select(false) | {\"a\": [10, 20]}.a[$i]]",
            "a: 1\n",
            "[null]\n",
        ),
        (
            "\"k\" as $k | [select(false) | {\"a\": {\"k\": 1, \"m\": 2}}.a[$k]]",
            "a: 1\n",
            "[1]\n",
        ),
        // `with_dtf` wrapping a dotless bracket on `$y`
        (
            ".a as $y | select(false) | with_dtf(\"2006\"; $y[-5])",
            ARR2,
            "1\n2\n",
        ),
        (
            ".a as $y | select(false) | with_dtf(\"2006\"; $y[0])",
            ARR2,
            "1\n2\n",
        ),
        // Empty fan-out, scalar nav emptiness, collects, map, comma, arithmetic, and chained once
        (
            ".a as $y | .c[] | $y[-5]",
            "a: [10, 20]\nc: []\n",
            "10\n20\n",
        ),
        (
            "1 as $i | .a as $y | .c[] | $y[$i]",
            "a: [10, 20]\nc: []\n",
            "10\n20\n",
        ),
        (
            ".a as $y | .c[] | $y[error(\"boom\")]",
            "a: [10, 20]\nc: []\n",
            "10\n20\n",
        ),
        (".a as $y | .sc.x | $y[-5]", "a: [1, 2]\nsc: 5\n", "1\n2\n"),
        (".a as $y | [select(false) | $y[-5]]", ARR2, "[1,2]\n"),
        (
            ".a as $y | .c | map(select(false) | $y[-5])",
            ARR2,
            "[1,2]\n",
        ),
        (
            ".a as $y | .c | map(select(false) | $y[-5])",
            "a: [1, 2]\nc: []\n",
            "[]\n",
        ),
        (
            ".a as $y | .c | map(select(false) | $y[-5])",
            "a: [1, 2]\nc: {}\n",
            "{}\n",
        ),
        (
            ".a as $y | .c | map(select(false) | $y[-5])",
            "a: [1, 2]\nc: null\n",
            "[]\n",
        ),
        (
            ".a as $y | .c | map(select(false) | $y[-5])",
            "a: [1, 2]\nc: 5\n",
            "5\n",
        ),
        (".a as $y | .c | map(select(. > 3) | $y[0])", ARR2, "[1]\n"),
        (
            ".a as $y | .c | map(select(. > 10) | $y[-5])",
            ARR2,
            "[1,2]\n",
        ),
        (
            ".a as $y | .c | map(select(. > 3) | $y[. - 4])",
            "a: [10, 20]\nc: [3, 4]\n",
            "[10]\n",
        ),
        (".a as $y | .c[] | (select(false) | $y[-5])", ARR2, "1\n2\n"),
        (".a as $y | .c[] | (select(. > 3) | $y[0])", ARR2, "1\n"),
        (
            ".a as $y | .c[] | (select(. > 10) | $y[-5])",
            ARR2,
            "1\n2\n",
        ),
        (".a as $y | select(false) | ($y[-5], 9)", ARR2, "1\n2\n9\n"),
        (
            "(-5) as $i | [10, 20] as $y | select(false) | ($y[$i], 9)",
            "a: 1\n",
            "10\n20\n9\n",
        ),
        (".a as $y | select(false) | $y[0] + 1", ARR2, "2\n3\n"),
        (".a as $y | select(false) | 1 + $y[0]", ARR2, "2\n3\n"),
        (
            ".a as $y | select(false) | $y[0] | select(false) | $y[-5]",
            ARR2,
            "1\n2\n",
        ),
        // Non-empty prefixes still index `$y` once (using first node of prefix for `.`-reading keys)
        (".a as $y | .c | $y[0]", ARR2, "1\n"),
        (".a as $y | .c[] | $y[0]", ARR2, "1\n"),
        (
            "1 as $i | .a as $y | .c[] | $y[$i]",
            "a: [10, 20]\nc: [3, 4]\n",
            "20\n",
        ),
        (".a as $y | .c | $y[.k]", "a: [10, 20]\nc: {k: 1}\n", "20\n"),
        (
            ".a as $y | .c[] | $y[.x]",
            "a: [10, 20, 30]\nc: [{x: 2}, {x: 0}]\n",
            "30\n",
        ),
        (
            ".a as $y | .c[] | $y[.x][.y]",
            "a: [[1, 2], [3, 4]]\nc: [{x: 1, y: 0}, {x: 0, y: 1}]\n",
            "3\n",
        ),
        // `map($y[$i])` / `map($y[.])` keep dotless `IndexExpr` as a once-stage over the whole list
        (
            "0 as $i | [10, 20] as $y | [1, 2, 3] | map($y[$i])",
            "a: 1\n",
            "[10]\n",
        ),
        (
            "[10, 20, 30] as $y | [1, 2] | map($y[.])",
            "a: 1\n",
            "[20]\n",
        ),
    ];

    for (filter, doc, expected) in ok_cases {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    let err_cases: &[(&str, &str, &str)] = &[
        (
            ".a as $y | select(false) | $y | .[-5]",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | select(false) | ($y | .[-5])",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | select(false) | $y.[-5]",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(-5) as $i | [10, 20] as $y | select(false) | $y.[$i]",
            "a: 1\n",
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(-5) as $i | {\"b\": [10, 20]} as $y | select(false) | ($y.b[$i], 9)",
            "a: 1\n",
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | select(false) | with_dtf(\"2006\"; $y | .[-5])",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | (select(false) | $y)[-5]",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | select(false) | $y[0] | $y[-5]",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | .c | $y[-5]",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | .c[] | $y[-5]",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | .c[] | $y[error(\"boom\")]",
            ARR2,
            "Error: boom\n",
        ),
        (".a as $y | error(\"pre\") | $y[-5]", ARR2, "Error: pre\n"),
        (
            ".a as $y | (1, error(\"late\")) | $y[0]",
            ARR2,
            "Error: late\n",
        ),
        (
            ".a as $y | (1, error(\"late\")) | $y[.k]",
            "a: [1, 2]\nk: 0\n",
            "Error: late\n",
        ),
        (
            ".a as $y | select(false) | $y[0].b[-5]",
            "a: [{b: [1, 2]}, {b: [3, 4]}]\n",
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "0 as $i | .a as $y | select(false) | $y[$i].b[-5]",
            "a: [{b: [1, 2]}, {b: [3, 4]}]\n",
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | .c | map(select(. > 3) | $y[-5])",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
    ];

    for (filter, doc, expected_err) in err_cases {
        let (out, err, code) = run(filter, doc)?;
        assert_ne!(code, 0, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_eq!(err, *expected_err, "{filter}");
    }
    Ok(())
}

/// `env(NAME)` / `strenv(NAME)` dotless vs dotted/piped brackets after an empty context.
#[test]
fn empty_context_env_bracket_reads_8933() -> Result<()> {
    let vars = &[("SUCCINCTLY_Q8933", "[10, 20]")];
    let ok_cases: &[(&str, &str, &str)] = &[
        (
            "select(false) | env(SUCCINCTLY_Q8933)[0]",
            "a: 1\n",
            "10\n20\n",
        ),
        (
            "select(false) | env(SUCCINCTLY_Q8933)[-5]",
            "a: 1\n",
            "10\n20\n",
        ),
        (
            "select(false) | env(SUCCINCTLY_Q8933).[0]",
            "a: 1\n",
            "10\n",
        ),
        ("select(false) | strenv(SUCCINCTLY_Q8933)[0]", "a: 1\n", ""),
        (
            ".a as $y | select(false) | with_dtf(strenv(SUCCINCTLY_Q8933); $y[-5])",
            ARR2,
            "1\n2\n",
        ),
    ];
    for (filter, doc, expected) in ok_cases {
        let (out, err, code) = run_with_env(filter, doc, vars)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    let err_cases: &[(&str, &str)] = &[
        (
            "select(false) | env(SUCCINCTLY_Q8933).[-5]",
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "select(false) | env(SUCCINCTLY_Q8933) | .[-5]",
            "Error: index [-5] out of range, array size is 2\n",
        ),
    ];
    for (filter, expected_err) in err_cases {
        let (out, err, code) = run_with_env(filter, "a: 1\n", vars)?;
        assert_ne!(code, 0, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_eq!(err, *expected_err, "{filter}");
    }
    Ok(())
}

/// Mappings (`$y["b"]` vs `$y.b`), scalars, `null`, and empty collections after an empty context.
#[test]
fn empty_context_var_bracket_reads_on_maps_and_scalars_8933() -> Result<()> {
    let ok_cases: &[(&str, &str, &str)] = &[
        // Bracket splats mapping values; dot field indexes the mapping
        (".a as $y | select(false) | $y[\"b\"]", MAP, "1\n2\n"),
        (".a as $y | select(false) | $y[\"missing\"]", MAP, "1\n2\n"),
        (".a as $y | select(false) | $y[0]", MAP, "1\n2\n"),
        (
            "\"b\" as $k | .a as $y | select(false) | $y[$k]",
            MAP,
            "1\n2\n",
        ),
        (".a as $y | select(false) | $y.b", MAP, "1\n"),
        (".a as $y | select(false) | $y.missing", MAP, "null\n"),
        (".a as $y | select(false) | $y | .[\"b\"]", MAP, "1\n"),
        (
            ".a as $y | select(false) | $y | .[\"missing\"]",
            MAP,
            "null\n",
        ),
        (
            ".a as $y | select(false) | $y[\"b\"][\"c\"]",
            NESTED_MAP,
            "1\n2\n",
        ),
        (".a as $y | select(false) | $y.b[\"c\"]", NESTED_MAP, "1\n"),
        (".a as $y | select(false) | $y[\"b\"].c", NESTED_MAP, "1\n"),
        // Scalars, null, and empty containers splat to nothing (and let a later constant re-emit)
        (".a as $y | select(false) | $y[0]", "a: 5\n", ""),
        (".a as $y | select(false) | $y[\"x\"]", "a: 5\n", ""),
        (".a as $y | select(false) | $y[0]", "a: hi\n", ""),
        (".a as $y | select(false) | $y[\"x\"]", "a: hi\n", ""),
        (".a as $y | select(false) | $y[0]", "a: null\n", ""),
        (".a as $y | select(false) | $y[\"x\"]", "a: null\n", ""),
        (".a as $y | select(false) | $y.x", "a: null\n", "null\n"),
        (".a as $y | select(false) | $y[0]", "a: []\n", ""),
        (".a as $y | select(false) | $y[-5]", "a: []\n", ""),
        (".a as $y | select(false) | $y[0]", "a: {}\n", ""),
        (".a as $y | select(false) | $y[\"x\"]", "a: {}\n", ""),
        (".a as $y | select(false) | $y[0] | 9", "a: []\n", "9\n"),
        (".a as $y | select(false) | $y[0] | 9", "a: 5\n", "9\n"),
        // Write RHS
        (
            ".a as $y | .c = [select(false) | $y[-5]]",
            "a: [1, 2]\nc: 0\n",
            "{\"a\":[1,2],\"c\":[1,2]}\n",
        ),
        (
            ".a as $y | .c = (select(false) | $y[-5])",
            "a: [1, 2]\nc: 0\n",
            "{\"a\":[1,2],\"c\":2}\n",
        ),
        (
            ".a as $y | .c |= (select(false) | $y[-5])",
            "a: [1, 2]\nc: 0\n",
            "{\"a\":[1,2],\"c\":1}\n",
        ),
    ];

    for (filter, doc, expected) in ok_cases {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Dot field followed by out-of-range bracket still errors
    let (out, err, code) = run(
        ".a as $y | select(false) | $y.b[-5]",
        "a: {b: [10, 20], d: [30, 40]}\n",
    )?;
    assert_ne!(code, 0);
    assert_eq!(out, "");
    assert_eq!(err, "Error: index [-5] out of range, array size is 2\n");
    Ok(())
}

/// Write forms (`=`, `|=`, `+=`, `//`, `del(...)`, Pass 2 `DontAutoCreate`) leave the document
/// unchanged when `$y[k]` splats over an empty context while preserving RHS/update/non-empty errors.
#[test]
fn empty_context_var_bracket_writes_and_del_8933() -> Result<()> {
    let ok_cases: &[(&str, &str, &str)] = &[
        // Issue #8933 write forms on arrays
        ("(.a as $y | select(false) | $y[-5]) = 5", ARR2, ARR2_JSON),
        ("(.a as $y | select(false) | $y[0]) = 5", ARR2, ARR2_JSON),
        ("(.a as $y | select(false) | $y[-5]) |= 5", ARR2, ARR2_JSON),
        ("(.a as $y | select(false) | $y[0]) |= 5", ARR2, ARR2_JSON),
        ("(.a as $y | select(false) | $y[-5]) += 1", ARR2, ARR2_JSON),
        (
            "(.a as $y | select(false) | $y[\"x\"]) = 5",
            ARR2,
            ARR2_JSON,
        ),
        (".a as $y | (select(false) | $y[-5]) = 5", ARR2, ARR2_JSON),
        (
            "(-5 as $i | .a as $y | select(false) | $y[$i]) = 5",
            ARR2,
            ARR2_JSON,
        ),
        (
            "(.a as $y | select(false) | $y[error(\"boom\")]) = 5",
            ARR2,
            ARR2_JSON,
        ),
        (
            "(.a as $y | select(false) | $y[0][0]) = 5",
            NESTED_ARR,
            "{\"a\":[[10,20],[30,40]],\"c\":[1]}\n",
        ),
        // Empty array / scalar splat yields zero targets, so RHS / update filter never runs
        (
            "(.a as $y | select(false) | $y[-5]) = error(\"rhs\")",
            "a: []\nc: [3, 4]\n",
            "{\"a\":[],\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) = error(\"rhs\")",
            "a: 5\nc: [3, 4]\n",
            "{\"a\":5,\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) += error(\"rhs\")",
            "a: []\nc: [3, 4]\n",
            "{\"a\":[],\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) += error(\"rhs\")",
            "a: 5\nc: [3, 4]\n",
            "{\"a\":5,\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y.b) = error(\"rhs\")",
            "a: {}\nc: [3, 4]\n",
            "{\"a\":{},\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) |= error(\"rhs\")",
            "a: []\nc: [3, 4]\n",
            "{\"a\":[],\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) |= error(\"rhs\")",
            "a: 5\nc: [3, 4]\n",
            "{\"a\":5,\"c\":[3,4]}\n",
        ),
        // Empty fan-out and scalar-nav prefixes before `$y[-5]`
        (
            "(.a as $y | .c[] | $y[-5]) = 5",
            "a: [1, 2]\nc: []\n",
            "{\"a\":[1,2],\"c\":[]}\n",
        ),
        (
            "(.a as $y | ((.sc.x | $y[-5]) // .c[0])) = 5",
            "a: [1, 2]\nc: [3, 4]\nsc: 5\n",
            "{\"a\":[1,2],\"c\":[3,4],\"sc\":5}\n",
        ),
        (
            "(.a as $y | ((.sc.x | $y[-5]) // .c[0])) = 5",
            "a: []\nc: [3, 4]\nsc: 5\n",
            "{\"a\":[],\"c\":[5,4],\"sc\":5}\n",
        ),
        // `//` fallback depends on the splatted values' truthiness
        (
            "((.a as $y | select(false) | $y[-5]) // .c[0]) = 5",
            ARR2,
            ARR2_JSON,
        ),
        (
            ".a as $y | ((select(false) | $y[-5]) // .c[0]) = 5",
            ARR2,
            ARR2_JSON,
        ),
        (
            "((.a as $y | select(false) | $y[-5]) // .c[0]) = 5",
            "a: []\nc: [3, 4]\n",
            "{\"a\":[],\"c\":[5,4]}\n",
        ),
        (
            "((.a as $y | select(false) | $y[-5]) // .c[0]) = 5",
            "a: [false]\nc: [3, 4]\n",
            "{\"a\":[false],\"c\":[5,4]}\n",
        ),
        (
            "((.a as $y | select(false) | $y[-5]) // .c[0]) = 5",
            "a: [null]\nc: [3, 4]\n",
            "{\"a\":[null],\"c\":[5,4]}\n",
        ),
        // Pass 2 `DontAutoCreate` empty context after `$y.missing` (both direct and behind `select(true)`)
        (
            "(.a as $y | (($y.missing | $y[\"missing\"]) // .c.b)) = 5",
            MAP,
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | $y[\"missing\"]) // .c.b)) = 5",
            "a: {b: false}\nc: {b: 1}\n",
            "{\"a\":{\"b\":false},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing | $y[\"missing\"]) // .c.b)) = 5",
            "a: {}\nc: {b: 1}\n",
            "{\"a\":{},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ((select(true) | $y.missing | $y[\"missing\"]) // .c.b)) = 5",
            MAP,
            MAP_JSON,
        ),
        (
            "(.a as $y | ((select(true) | $y.missing | $y[\"missing\"]) // .c.b)) = 5",
            "a: {b: false}\nc: {b: 1}\n",
            "{\"a\":{\"b\":false},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ((select(true) | $y.missing | $y[\"missing\"]) // .c.b)) = 5",
            "a: {}\nc: {b: 1}\n",
            "{\"a\":{},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ((.c | $y.missing | $y[\"missing\"]) // .c.b)) = 5",
            MAP,
            MAP_JSON,
        ),
        (
            "(.a as $y | ((.c | $y.missing | $y[\"missing\"]) // .c.b)) = 5",
            "a: {b: false}\nc: {b: 1}\n",
            "{\"a\":{\"b\":false},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ((.c | $y.missing | $y[\"missing\"]) // .c.b)) = 5",
            "a: {}\nc: {b: 1}\n",
            "{\"a\":{},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ((select(false) | $y[\"missing\"]) // .c.b)) = 5",
            MAP,
            MAP_JSON,
        ),
        (
            "(.a as $y | ((select(false) | $y[\"missing\"]) // .c.b)) = 5",
            "a: {}\nc: {b: 1}\n",
            "{\"a\":{},\"c\":{\"b\":5}}\n",
        ),
        // Mappings
        ("(.a as $y | select(false) | $y[\"x\"]) = 5", MAP, MAP_JSON),
        ("(.a as $y | select(false) | $y[\"b\"]) = 5", MAP, MAP_JSON),
        ("(.a as $y | select(false) | $y.b) = 5", MAP, MAP_JSON),
        // `del(...)`
        ("del(.a as $y | select(false) | $y[-5])", ARR2, ARR2_JSON),
        ("del(.a as $y | select(false) | $y[0])", ARR2, ARR2_JSON),
        (".a as $y | del(select(false) | $y[-5])", ARR2, ARR2_JSON),
        (
            ".a as $y | del(select(false) | $y[0] | parent)",
            ARR2,
            "{\"c\":[3,4]}\n",
        ),
        (
            ".a as $y | del(.c[] | $y[-5])",
            "a: [1, 2]\nc: []\n",
            "{\"a\":[1,2],\"c\":[]}\n",
        ),
        (
            "del(.a as $y | .c[] | $y[.k])",
            "a: [1, 2]\nc: [{k: 0}]\n",
            "{\"a\":[1,2],\"c\":[{\"k\":0}]}\n",
        ),
        (
            "del(.a as $y | .c[] | $y[.k])",
            "a: [1, 2]\nc: []\n",
            "{\"a\":[1,2],\"c\":[]}\n",
        ),
    ];

    for (filter, doc, expected) in ok_cases {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    let err_cases: &[(&str, &str, &str)] = &[
        (
            "(.a as $y | select(false) | $y[-5]) |= error(\"boom\")",
            ARR2,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .sc.x | $y[-5]) |= error(\"boom\")",
            "a: [1, 2]\nsc: 5\n",
            "Error: boom\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) = error(\"rhs\")",
            ARR2,
            "Error: rhs\n",
        ),
        (
            "(.a as $y | select(false) | $y[-5]) += error(\"rhs\")",
            ARR2,
            "Error: rhs\n",
        ),
        (
            "(.a as $y | select(false) | $y | .[-5]) = 5",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "del(.a as $y | select(false) | $y | .[-5])",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            ".a as $y | del(.c[] | $y[-5])",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "del(.a as $y | .c[] | $y[.k])",
            "a: [1, 2]\nc: [{k: -5}]\n",
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | .c[] | $y[-5]) = 5",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | select(false) | $y.b[-5]) = 5",
            "a: {b: [1, 2]}\n",
            "Error: index [-5] out of range, array size is 2\n",
        ),
    ];

    for (filter, doc, expected_err) in err_cases {
        let (out, err, code) = run(filter, doc)?;
        assert_ne!(code, 0, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_eq!(err, *expected_err, "{filter}");
    }
    Ok(())
}

/// Multi-document YAML, `--eval-all`, YAML comment preservation, and jq mode invariance.
#[test]
fn multidoc_yaml_presentation_and_jq_unchanged_8933() -> Result<()> {
    // Default YAML output on single-doc and multi-doc
    let (out, err, code) =
        run_yq_stdin_with_stderr(".a as $y | select(false) | $y[-5]", ARR2, &["-o=yaml"])?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "1\n2\n", ""));

    let multidoc = "a: [1, 2]\n---\na: [3, 4]\n";
    let (out, err, code) =
        run_yq_stdin_with_stderr(".a as $y | select(false) | $y[-5]", multidoc, &["-o=yaml"])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "1\n2\n---\n3\n4\n", "")
    );

    // `--eval-all` across multiple documents
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".a as $y | select(false) | $y[-5]",
        multidoc,
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "1\n2\n3\n4\n", ""));

    let (out, err, code) = run_yq_stdin_with_stderr(
        ".a as $y | select(false) | ($y[-5], 9)",
        multidoc,
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "1\n2\n9\n3\n4\n9\n", "")
    );

    let (out, err, code) = run_yq_stdin_with_stderr(
        ".a as $y | select(di == 1) | $y[0]",
        multidoc,
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "1\n3\n", ""));

    let (out, err, code) = run_yq_stdin_with_stderr(
        ".a as $y | select(di == 9) | $y[-5]",
        multidoc,
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "1\n2\n3\n4\n", ""));

    let ea_dyn = "a: [10, 20]\nc: [{k: 1}]\n---\na: [30, 40]\nc: [{k: 0}]\n";
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".a as $y | .c[] | $y[.k]",
        ea_dyn,
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "20\n40\n", ""));

    // No-op write preserves YAML comments and flow style
    let commented = "# head\na: [1, 2] # keep\nc: [3, 4]\n";
    let (out, err, code) =
        run_yq_stdin_with_stderr("(.a as $y | select(false) | $y[-5]) = 5", commented, &[])?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, commented, ""));

    // `jq` mode is 100% untouched (matches `/usr/bin/jq` 1.7.1)
    let jq_doc = "{\"a\":[1,2],\"c\":[3,4]}";
    for (filter, expected) in [
        (".a as $y | select(false) | $y[0]", ""),
        (".a as $y | select(false) | $y[-5]", ""),
        (
            "(.a as $y | select(false) | $y[-5]) = 5",
            "{\"a\":[1,2],\"c\":[3,4]}\n",
        ),
        (
            "(.a as $y | select(false) | $y[0]) = 5",
            "{\"a\":[1,2],\"c\":[3,4]}\n",
        ),
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, jq_doc, &["-c"])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "jq {filter}"
        );
    }
    Ok(())
}
