//! #8570: in jq mode, a lazy `map(f)` chain stops early only when every `map` stage passes
//! `expr_is_inert`. Otherwise every element runs before the first output leaves, matching jq
//! 1.7.1's eager `[.[] | f]` atomicity on both `fold_lazy_seq_stage`'s `first`/`.[0]` arm (in O(1)
//! memory) and `each_lazy_seq_iterate_sink` (`first(map(f) | .[])`, `limit`, `nth`, via
//! `Budget::Unbounded`). This retires both the #725 skip and ADR-0022's error skip.
//!
//! Inert `map` chains (`map(.)`, `map(tostring)`) still use `Budget::AtMost` and keep the
//! semi-index malformed-JSON skip (ADR-0018's #2103 amendment).
//!
//! Every expected stdout, stderr and exit code below (other than the explicitly marked derived
//! `line` row and the inert malformed-JSON rows) was captured from `/usr/bin/jq` 1.7.1
//! (macOS arm64) with `-c`.

use anyhow::Result;

use crate::{run_jq_full, run_jq_interleaved};

const ADD_ERR: &str = "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n";

/// Both spellings of all 14 pairs from #8570's decision comment over `[1,"x",3]`, each captured
/// from `/usr/bin/jq` 1.7.1.
const SPELLING_PAIRS: &[(&str, &str, &str, &str, i32)] = &[
    ("map(.+1) | first(.[])", "first(map(.+1)[])", "", ADD_ERR, 5),
    (
        "map(.+1) | limit(1; .[])",
        "limit(1; map(.+1)[])",
        "",
        ADD_ERR,
        5,
    ),
    ("map(.+1) | nth(0)", "nth(0; map(.+1)[])", "", ADD_ERR, 5),
    ("map(.+1) | .[0]?", "map(.+1) | .[0]", "", ADD_ERR, 5),
    ("map(.+1) | [.[0]]", "[map(.+1) | .[0]]", "", ADD_ERR, 5),
    (
        "map(.+1) | .[0] as $x | $x",
        "map(.+1) | .[0] | tostring",
        "",
        ADD_ERR,
        5,
    ),
    ("map(.+1) | .[0.0]", "map(.+1)[0]", "", ADD_ERR, 5),
    ("map(.+1) | .[0]", "map(.+1) | first", "", ADD_ERR, 5),
    (
        "map(.+1) | first(.[] | select(. > 0))",
        "first(map(.+1) | .[] | select(. > 0))",
        "",
        ADD_ERR,
        5,
    ),
    (
        "map(select(.+1 > 0)) | first(.[])",
        "first(map(select(.+1 > 0)) | .[])",
        "",
        ADD_ERR,
        5,
    ),
    (
        "map(select(.+1 > 0)) | .[0]?",
        "map(select(.+1 > 0)) | .[0]",
        "",
        ADD_ERR,
        5,
    ),
    (
        "sort | map(.+1) | .[0]?",
        "sort | map(.+1) | .[0]",
        "",
        ADD_ERR,
        5,
    ),
    (
        "map(.+1) | reduce .[0] as $x (0; $x)",
        "reduce (map(.+1) | .[0]) as $x (0; $x)",
        "",
        ADD_ERR,
        5,
    ),
    (
        r#"try (map(.+1) | first(.[])) catch "c""#,
        r#"try (map(.+1) | first) catch "c""#,
        "\"c\"\n",
        "",
        0,
    ),
];

/// `(program, input, stdout, stderr, exit_code)` — effect, control-flow and `try`/`catch` rows,
/// all captured from `/usr/bin/jq` 1.7.1.
const EFFECT_ROWS: &[(&str, &str, &str, &str, i32)] = &[
    (
        "map(debug) | .[0]",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "map(debug) | first",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    ("map(stderr) | .[0]", "[1,2,3]", "1\n", "123", 0),
    ("map(stderr) | first", "[1,2,3]", "1\n", "123", 0),
    (
        "map(if . == 3 then halt else . end) | .[0]",
        "[1,2,3]",
        "",
        "",
        0,
    ),
    (
        "map(if . == 3 then halt else . end) | first",
        "[1,2,3]",
        "",
        "",
        0,
    ),
    (
        r#"map(if . == 3 then ("bye"|halt_error(3)) else . end) | first"#,
        "[1,2,3]",
        "",
        "bye",
        3,
    ),
    (
        r#"map(if . == 3 then ("bye"|halt_error(3)) else . end) | .[0]"#,
        "[1,2,3]",
        "",
        "bye",
        3,
    ),
    (
        "[label $l | map(if . == 2 then break $l else . end) | .[0]]",
        "[1,2,3]",
        "[]\n",
        "",
        0,
    ),
    (
        "[label $l | map(if . == 2 then break $l else . end) | first]",
        "[1,2,3]",
        "[]\n",
        "",
        0,
    ),
    (
        r#"try (map(.+1) | .[0]) catch "fallback""#,
        r#"[1,"x",3]"#,
        "\"fallback\"\n",
        "",
        0,
    ),
    (
        r#"try (map(.+1) | first) catch "fallback""#,
        r#"[1,"x",3]"#,
        "\"fallback\"\n",
        "",
        0,
    ),
    (
        "map(debug | .+1) | .[0]",
        r#"[1,"x",3]"#,
        "",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",\"x\"]\njq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n",
        5,
    ),
    (
        "map(debug | if . == 3 then halt else . end) | .[0]",
        "[1,2,3]",
        "",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "map(label $l | if . == 2 then break $l else . end) | .[0]",
        "[1,2,3]",
        "1\n",
        "",
        0,
    ),
    (
        "first(map(debug) | .[])",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "limit(1; map(debug) | .[])",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "nth(0; map(debug) | .[])",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    ("first(map(stderr) | .[])", "[1,2,3]", "1\n", "123", 0),
    (
        "first(map(if . == 3 then halt else . end) | .[])",
        "[1,2,3]",
        "",
        "",
        0,
    ),
    (
        "limit(1; map(if . == 3 then halt else . end) | .[])",
        "[1,2,3]",
        "",
        "",
        0,
    ),
    (
        "nth(0; map(if . == 3 then halt else . end) | .[])",
        "[1,2,3]",
        "",
        "",
        0,
    ),
    (
        r#"first(map(if . == 3 then ("bye"|halt_error(3)) else . end) | .[])"#,
        "[1,2,3]",
        "",
        "bye",
        3,
    ),
    (
        "[label $l | first(map(if . == 2 then break $l else . end) | .[])]",
        "[1,2,3]",
        "[]\n",
        "",
        0,
    ),
    (
        "first(map(debug) | .[] | select(. > 1))",
        "[1,2,3]",
        "2\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "first(map(debug | .+1) | .[])",
        r#"[1,"x",3]"#,
        "",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",\"x\"]\njq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n",
        5,
    ),
    (
        "first(map(debug | if . == 3 then halt else . end) | .[])",
        "[1,2,3]",
        "",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
    (
        "def bump: debug; first(map(bump) | .[])",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
    ),
];

#[test]
fn all_14_spelling_pairs_agree_and_match_jq_8570() -> Result<()> {
    let input = r#"[1,"x",3]"#;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.json");
    std::fs::write(&path, input)?;
    let file = path.to_string_lossy().into_owned();

    for (idx, (twin_a, twin_b, want_out, want_err, want_code)) in SPELLING_PAIRS.iter().enumerate()
    {
        let want = ((*want_out).to_string(), (*want_err).to_string(), *want_code);
        for program in [twin_a, twin_b] {
            let got_stdin = run_jq_full(&["-c", program], Some(input))?;
            assert_eq!(got_stdin, want, "pair {idx} stdin: `{program}`");

            let (out, err, code) = run_jq_full(&["-c", program, &file], None)?;
            let err_norm = err.replace(&file, "<stdin>");
            assert_eq!((out, err_norm, code), want, "pair {idx} file: `{program}`");
        }
    }
    Ok(())
}

#[test]
fn map_first_and_sink_effects_match_jq_8570() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (idx, (program, input, want_out, want_err, want_code)) in EFFECT_ROWS.iter().enumerate() {
        let want = ((*want_out).to_string(), (*want_err).to_string(), *want_code);
        let got_stdin = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!(got_stdin, want, "stdin row {idx}: `{program}` on `{input}`");

        let path = dir.path().join(format!("row_{idx}.json"));
        std::fs::write(&path, input)?;
        let file = path.to_string_lossy().into_owned();
        let (out, err, code) = run_jq_full(&["-c", program, &file], None)?;
        let err_norm = err.replace(&file, "<stdin>");
        assert_eq!(
            (out, err_norm, code),
            want,
            "file row {idx}: `{program}` on `{input}`"
        );
    }
    Ok(())
}

/// #8570: the drain completes before the first output is written, so all three `DEBUG` lines
/// precede `1` on a combined stdout+stderr stream — matching jq 1.7.1.
#[test]
fn map_debug_drains_before_first_output_leaves_8570() -> Result<()> {
    let want = "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n1\n".to_string();
    for program in [
        "map(debug) | .[0]",
        "map(debug) | first",
        "first(map(debug) | .[])",
        "limit(1; map(debug) | .[])",
        "nth(0; map(debug) | .[])",
    ] {
        assert_eq!(
            run_jq_interleaved(&["-c", program], Some("[1,2,3]\n"))?,
            (want.clone(), 0),
            "interleaved order for `{program}`"
        );
    }
    Ok(())
}

/// #8570: `(map(input) | .[0]), input, line` keeps the program on the cursor evaluator because of
/// `line` (the #1504 cursor-metadata carve-out). Before #8570, `map(input) | .[0]` pulled only
/// `10`, `input` consumed `20`, and `30` and `40` leaked to the main loop (exiting 5 on `30`).
/// Now `map(input) | .[0]` drains `10`, `20`, `30` and returns `10`, `input` consumes `40`, and
/// `line` returns `1`.
///
/// The expected output `10\n40\n1\n` is derived rather than captured from jq 1.7.1, because jq
/// 1.7.1 does not define the succinctly extension `line` (captured `(map(input) | .[0]), input`
/// against `/usr/bin/jq` 1.7.1 is `10\n40\n`, exit 0).
#[test]
fn map_input_first_drains_on_cursor_route_with_line_extension_8570() -> Result<()> {
    let input = "[1,2,3]\n10\n20\n30\n40\n";
    let (stdout, stderr, code) =
        run_jq_full(&["-c", "(map(input) | .[0]), input, line"], Some(input))?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("10\n40\n1\n", "", 0)
    );
    Ok(())
}

/// #8570 / ADR-0022 amendment: inert `map` chains (`map(.)`, `map(tostring)`) still use
/// `Budget::AtMost` and keep the semi-index malformed-JSON skip (ADR-0018's #2103 amendment),
/// while unbounded `map(.) | .[]` still raises.
#[test]
fn inert_map_keeps_malformed_json_skip_under_truncators_8570() -> Result<()> {
    for (input, program, want_out) in [
        ("[1,2,,4]", "first(map(.) | .[])", "1\n"),
        ("[1,2,,4]", "limit(1; map(.) | .[])", "1\n"),
        ("[1,2,,4]", "nth(0; map(.) | .[])", "1\n"),
        ("[1,2,,4]", "map(.) | .[0]", "1\n"),
        ("[1,2,,4]", "first(map(tostring) | .[])", "\"1\"\n"),
        (
            r#"{"a":1,123:2}"#,
            "first(keys_unsorted | map(.) | .[])",
            "\"a\"\n",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want_out, "", 0),
            "inert skip row `{program}` on `{input}`"
        );
    }

    let (stdout, stderr, code) = run_jq_full(&["-c", "map(.) | .[]"], Some("[1,2,,4]"))?;
    assert_eq!((stdout.as_str(), code), ("", 5), "stderr: {stderr}");
    Ok(())
}
