//! #8364: `reverse` followed by chainable stages (`reverse | length`, `reverse | .[0]`,
//! `reverse | .[:5]`, ...) over a document node stays one native leaf on the call machine so the
//! shipped evaluator keeps `reverse`'s lazy cursor sequence without decoding every element at the
//! leaf boundary.
//!
//! Every expected output and error message was captured from `/usr/bin/jq` 1.7.1 (macOS arm64).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` that routes the program onto the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(input_json, filter, stdout, error_suffix, exit_code)` — every row matches `/usr/bin/jq` 1.7.1.
/// When `exit_code == 5`, stderr is `jq: error (at <loc>): {error_suffix}\n`.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    ("[1,2,3]", "reverse | length", "3\n", "", 0),
    ("[]", "reverse | length", "0\n", "", 0),
    ("[10,20,30]", "reverse | .[0]", "30\n", "", 0),
    ("[10,20,30]", "reverse | .[-1]", "10\n", "", 0),
    ("[10,20,30,40]", "reverse | .[:2]", "[40,30]\n", "", 0),
    ("[]", "reverse | .[0]", "null\n", "", 0),
    ("null", "reverse | length", "0\n", "", 0),
    ("\"\"", "reverse | length", "0\n", "", 0),
    ("0", "reverse | length", "0\n", "", 0),
    ("{}", "reverse | length", "0\n", "", 0),
    (
        "\"abc\"",
        "reverse | length",
        "",
        "Cannot index string with number",
        5,
    ),
    (
        "1",
        "reverse | length",
        "",
        "Cannot index number with number",
        5,
    ),
    (
        "{\"a\":1}",
        "reverse | length",
        "",
        "Cannot index object with number",
        5,
    ),
    (
        "true",
        "reverse | length",
        "",
        "boolean (true) has no length",
        5,
    ),
    (
        "false",
        "reverse | length",
        "",
        "boolean (false) has no length",
        5,
    ),
    ("null", "reverse | .[0]", "null\n", "", 0),
    ("{}", "reverse | .[0]", "null\n", "", 0),
    (
        "\"abc\"",
        "reverse | .[0]",
        "",
        "Cannot index string with number",
        5,
    ),
    (
        "true",
        "reverse | .[0]",
        "",
        "boolean (true) has no length",
        5,
    ),
    ("[1,2,3]", "reverse | reverse | .[0]", "1\n", "", 0),
    ("[{\"a\":1},{\"a\":2}]", "reverse | .[0].a", "2\n", "", 0),
    (
        "\"abc\"",
        "reverse | .[0]?",
        "",
        "Cannot index string with number",
        5,
    ),
    ("\"abc\"", "(reverse | .[0])?", "", "", 0),
    ("[[1,2],[3],[4,5,6]]", "reverse | length", "3\n", "", 0),
    (
        "[[1,2],[3],[4,5,6]]",
        "reverse | .[0] | length",
        "3\n",
        "",
        0,
    ),
    ("[1,2,3]", "reverse | map(. + 1) | .[0]", "4\n", "", 0),
    ("[10,20,30]", "reverse | length | d(0)", "3\n", "", 0),
    ("[10,20,30]", "reverse | .[0] | d(0)", "30\n", "", 0),
    (
        "[10,20,30]",
        "def length: 99; reverse | length",
        "99\n",
        "",
        0,
    ),
    (
        "[10,20,30]",
        "def reverse: [9]; reverse | length",
        "1\n",
        "",
        0,
    ),
    ("[1,2,3]", "reverse | empty", "", "", 0),
    (
        "\"abc\"",
        "reverse | empty",
        "",
        "Cannot index string with number",
        5,
    ),
    (
        "[1,2,3]",
        "reverse | .a",
        "",
        "Cannot index array with string \"a\"",
        5,
    ),
    ("[1,2,3]", "reverse | .a?", "", "", 0),
    (
        "[1,2,3]",
        ". as $x | reverse | . + $x",
        "[3,2,1,1,2,3]\n",
        "",
        0,
    ),
    (
        "[1,2,3]",
        "(if false then path(.a) else empty end), (reverse | length)",
        "3\n",
        "",
        0,
    ),
    (
        "[10,20,30]",
        "(if false then path(.a) else empty end), (reverse | .[0])",
        "30\n",
        "",
        0,
    ),
];

/// Runs each row over an owned value (stdin), over a document file via the machine, and over the
/// shipped evaluator; all three match jq 1.7.1.
#[test]
fn reverse_chains_match_jq_on_owned_and_file_inputs_8364() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (idx, (input, filter, stdout, err_msg, exit)) in ROWS.iter().enumerate() {
        let with_def = format!("{DEF}{filter}");
        let want_stdin_err = if err_msg.is_empty() {
            String::new()
        } else {
            format!("jq: error (at <stdin>:0): {err_msg}\n")
        };

        // Stdin / owned path:
        let machine_stdin = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(
            machine_stdin,
            ((*stdout).to_string(), want_stdin_err.clone(), *exit),
            "machine stdin: {input} | {filter}"
        );
        let shipped_stdin = run_jq_shipped(&["-c", &with_def], Some(input))?;
        assert_eq!(
            shipped_stdin,
            ((*stdout).to_string(), want_stdin_err, *exit),
            "shipped stdin: {input} | {filter}"
        );

        // File / document-node path (forced over-document via threshold=0):
        let path = dir.path().join(format!("row_{idx}.json"));
        std::fs::write(&path, input)?;
        let want_file_err = if err_msg.is_empty() {
            String::new()
        } else {
            format!("jq: error (at {}:0): {err_msg}\n", path.display())
        };
        let out = std::process::Command::new(crate::succinctly_bin())
            .args(["jq", "-c", &with_def])
            .arg(&path)
            .env("LC_ALL", "C")
            .env("SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES", "0")
            .output()?;
        let got = (
            String::from_utf8(out.stdout)?,
            String::from_utf8(out.stderr)?,
            out.status.code().unwrap_or(-1),
        );
        assert_eq!(
            got,
            ((*stdout).to_string(), want_file_err, *exit),
            "machine file: {input} | {filter}"
        );
    }
    Ok(())
}

/// Over a large array file (past the document-node threshold), `reverse | length`, `reverse | .[0]`
/// and `reverse | .[:5]` on the call machine match the shipped route identically.
#[test]
fn reverse_chains_over_large_file_match_shipped_8364() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("nums.json");
    let mut json = String::from("[");
    for i in 0..100_000usize {
        if i > 0 {
            json.push(',');
        }
        use std::fmt::Write;
        let _ = write!(json, "{i}");
    }
    json.push_str("]\n");
    std::fs::write(&path, json)?;

    for (filter, want) in [
        ("reverse | length", "100000\n"),
        ("reverse | .[0]", "99999\n"),
        ("reverse | .[:5]", "[99999,99998,99997,99996,99995]\n"),
        ("reverse | length | d(0)", "100000\n"),
        ("reverse | .[0] | d(0)", "99999\n"),
    ] {
        let with_def = format!("{DEF}{filter}");
        let machine = std::process::Command::new(crate::succinctly_bin())
            .args(["jq", "-c", &with_def])
            .arg(&path)
            .env("LC_ALL", "C")
            .output()?;
        assert_eq!(machine.status.code(), Some(0), "machine: {filter}");
        assert_eq!(
            String::from_utf8(machine.stdout)?,
            want,
            "machine: {filter}"
        );

        let shipped = std::process::Command::new(crate::succinctly_bin())
            .args(["jq", "-c", &with_def])
            .arg(&path)
            .env("LC_ALL", "C")
            .env("SUCCINCTLY_CALL_MACHINE", "0")
            .output()?;
        assert_eq!(shipped.status.code(), Some(0), "shipped: {filter}");
        assert_eq!(
            String::from_utf8(shipped.stdout)?,
            want,
            "shipped: {filter}"
        );
    }
    Ok(())
}

/// Malformed JSON arrays match the shipped route on both paths:
/// - default small-file call machine vs shipped owned evaluator (`SUCCINCTLY_CALL_MACHINE=0`),
///   running the exact same program text (`DEF + filter`);
/// - over-document call machine (`DOCUMENT_NODES=0`) vs shipped cursor evaluator (`filter`),
///   both staying lazy over the document cursor (catching structural errors like `[,]` and
///   `[1,2,]`, and decoding only touched elements).
#[test]
fn reverse_chains_over_malformed_json_match_shipped_8364() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let run =
        |program: &str, path: &std::path::Path, extra_env: Option<(&str, &str)>| -> Result<_> {
            let mut cmd = std::process::Command::new(crate::succinctly_bin());
            cmd.args(["jq", "-c", program]).arg(path).env("LC_ALL", "C");
            if let Some((k, v)) = extra_env {
                cmd.env(k, v);
            }
            let out = cmd.output()?;
            Ok((
                out.status.code(),
                String::from_utf8(out.stdout)?,
                String::from_utf8(out.stderr)?,
            ))
        };
    for (name, content) in [
        ("comma", "[,]"),
        ("trailing", "[1,2,]"),
        ("bad_mid", "[1,tru,3]"),
        ("bad_last", "[1,2,tru]"),
        ("bad_first", "[tru,2,3]"),
    ] {
        let path = dir.path().join(format!("{name}.json"));
        std::fs::write(&path, content)?;
        for filter in ["reverse | length", "reverse | .[0]", "reverse | .[:2]"] {
            let with_def = format!("{DEF}{filter}");
            // Same program text (`with_def`): materialized machine vs shipped owned evaluator.
            let machine_owned = run(&with_def, &path, None)?;
            let shipped_owned = run(&with_def, &path, Some(("SUCCINCTLY_CALL_MACHINE", "0")))?;
            assert_eq!(machine_owned, shipped_owned, "owned: {name} | {filter}");

            // Over-document machine vs shipped cursor evaluator.
            let machine_doc = run(
                &with_def,
                &path,
                Some(("SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES", "0")),
            )?;
            let shipped_doc = run(filter, &path, None)?;
            assert_eq!(machine_doc, shipped_doc, "doc: {name} | {filter}");
        }
    }
    Ok(())
}

/// Deeply nested owned arrays (>384 levels) and shared DAGs (2^30 leaves if serialized) stay off
/// the re-index bridge across `reverse` pipelines (#8364).
#[test]
fn reverse_chains_handle_deep_and_shared_owned_values_8364() -> Result<()> {
    for (prefix, want) in [
        ("reduce range(500) as $i (0; [.])", "1\n"),
        ("reduce range(100000) as $i (0; [.])", "1\n"),
        ("[1] | reduce range(30) as $_ (.; [., .])", "2\n"),
    ] {
        for tail in [
            "reverse | length",
            "reverse | .[0] | length",
            "reverse | reverse | length",
            "reverse | select(length > 0) | length",
            "reverse | map(.) | length",
        ] {
            let program = format!("{DEF}{prefix} | {tail}");
            let (out, err, exit) = run_jq_full(&["-nc", &program], None)?;
            assert_eq!(
                (out.as_str(), err.as_str(), exit),
                (want, "", 0),
                "{prefix} | {tail}"
            );
        }
    }
    Ok(())
}
