//! #8377: `map(f)` followed by chainable stages (`| length`, `| .[0]`, `| .[:5]`, `| first`,
//! `| last`, `| map(g)`) over a document node fuses into one over-node leaf so the shipped
//! evaluator streams `LazySeq` without building the whole result array in memory.
//!
//! Every expected output and error message was captured from `/usr/bin/jq` 1.7.1 (macOS arm64).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` that routes the program onto the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(input_json, filter, stdout, error_suffix, exit_code)` — every row matches `/usr/bin/jq` 1.7.1.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    ("[1,2,3]", "map(. + 1) | length", "3\n", "", 0),
    ("[]", "map(. + 1) | length", "0\n", "", 0),
    ("[10,20,30]", "map(. + 1) | .[0]", "11\n", "", 0),
    ("[10,20,30]", "map(. + 1) | .[-1]", "31\n", "", 0),
    ("[10,20,30,40]", "map(. + 1) | .[:2]", "[11,21]\n", "", 0),
    ("[10,20,30]", "map(. + 1) | first", "11\n", "", 0),
    ("[10,20,30]", "map(. + 1) | last", "31\n", "", 0),
    ("[]", "map(. + 1) | .[0]", "null\n", "", 0),
    ("[]", "map(. + 1) | first", "null\n", "", 0),
    ("[]", "map(. + 1) | last", "null\n", "", 0),
    ("[1,2,3]", "map(.) | length", "3\n", "", 0),
    ("[1,2,3]", "map(. + 1) | map(. * 2) | length", "3\n", "", 0),
    ("[1,2,3]", "map(. + 1) | map(. * 2) | .[0]", "4\n", "", 0),
    ("[1,2,3]", "map(. + 1) | map(. * 2) | .[-1]", "8\n", "", 0),
    ("[1,2,3,4]", "map(select(. > 2)) | length", "2\n", "", 0),
    ("[1,2,3,4]", "map(select(. > 2)) | .[0]", "3\n", "", 0),
    ("[[1],[2,3]]", "map(.[]) | length", "3\n", "", 0),
    ("[1,2]", "map(empty) | length", "0\n", "", 0),
    (r#"{"a":1,"b":2}"#, "map(. + 1) | length", "2\n", "", 0),
    (r#"{"a":1,"b":2}"#, "map(. + 1) | .[0]", "2\n", "", 0),
    (
        "null",
        "map(. + 1) | length",
        "",
        "Cannot iterate over null (null)",
        5,
    ),
    (
        "3",
        "map(. + 1) | length",
        "",
        "Cannot iterate over number (3)",
        5,
    ),
    (
        r#""abc""#,
        "map(. + 1) | length",
        "",
        r#"Cannot iterate over string ("abc")"#,
        5,
    ),
    ("[1,2,3]", r#"map(error("boom")) | length"#, "", "boom", 5),
    (
        "[1,2,3]",
        r#"map(if . == 2 then error("boom") else . end) | length"#,
        "",
        "boom",
        5,
    ),
    (
        "[1,2,3]",
        "label $out | map(if . == 2 then break $out else . end) | length",
        "",
        "",
        0,
    ),
    ("[1,2,3]", "map(. + 1) | empty", "", "", 0),
    (
        "[1,2,3]",
        "map(. + 1) | .a",
        "",
        r#"Cannot index array with string "a""#,
        5,
    ),
    ("[1,2,3]", "map(. + 1) | .a?", "", "", 0),
    (
        "[1,2,3]",
        ". as $x | map(. + 1) | . + $x",
        "[2,3,4,1,2,3]\n",
        "",
        0,
    ),
    ("[10,20,30]", "map(. + 1) | length | d(0)", "3\n", "", 0),
    ("[10,20,30]", "map(. + 1) | .[0] | d(0)", "11\n", "", 0),
    (
        "[10,20,30]",
        "def map(f): [99]; map(. + 1) | length",
        "1\n",
        "",
        0,
    ),
    (
        "[10,20,30]",
        "def length: 99; map(. + 1) | length",
        "99\n",
        "",
        0,
    ),
    (
        "[10,20,30]",
        "def select(f): .; map(select(. > 99)) | length",
        "3\n",
        "",
        0,
    ),
];

/// Runs each row over an owned value (stdin), over a document file via the machine, and over the
/// shipped evaluator; all three match jq 1.7.1.
#[test]
fn map_chains_match_jq_on_owned_and_file_inputs_8377() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (idx, (input, filter, stdout, err_msg, exit)) in ROWS.iter().enumerate() {
        let with_def = format!("{DEF}{filter}");
        let want_stdin_err = if err_msg.is_empty() {
            String::new()
        } else {
            format!("jq: error (at <stdin>:0): {err_msg}\n")
        };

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

/// Over a large array file (past the document-node threshold), `map(. + 1) | length`,
/// `map(. + 1) | .[0]`, `map(.) | length`, and `map(. + 1) | map(. * 2) | length` match the
/// shipped route identically.
#[test]
fn map_chains_over_large_file_match_shipped_8377() -> Result<()> {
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
        ("map(. + 1) | length", "100000\n"),
        ("map(. + 1) | .[0]", "1\n"),
        ("map(. + 1) | .[-1]", "100000\n"),
        ("map(. + 1) | .[:5]", "[1,2,3,4,5]\n"),
        ("map(.) | length", "100000\n"),
        ("map(. + 1) | map(. * 2) | length", "100000\n"),
        ("map(. + 1) | map(. * 2) | .[0]", "2\n"),
        ("map(. + 1) | length | d(0)", "100000\n"),
        ("map(. + 1) | .[0] | d(0)", "1\n"),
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

        // The program without the `def` (whose only call is in the stage after the chain, which
        // the shipped evaluators run as well): `SUCCINCTLY_CALL_MACHINE=0` no longer turns the
        // machine off in jq mode (#7977 step 11), so it compared the machine with itself (#8582).
        let shipped_program = filter.replace(" | d(0)", "");
        let shipped = std::process::Command::new(crate::succinctly_bin())
            .args(["jq", "-c", &shipped_program])
            .arg(&path)
            .env("LC_ALL", "C")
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

/// Over malformed JSON arrays the machine answers jq's parse error, and over document nodes it
/// answers as the shipped route does (#8582: the "shipped" side is the program without the
/// `def`, since `SUCCINCTLY_CALL_MACHINE=0` no longer turns the machine off in jq mode), except
/// where the shipped route's lazy `.[0]` never reads the malformed element.
#[test]
fn map_chains_over_malformed_json_match_jq_or_the_shipped_route_8377() -> Result<()> {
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
    // jq 1.7.1's answer to every filter below over each input (captured with the `def`).
    for (name, content, jq_error) in [
        (
            "comma",
            "[,]",
            "Expected value before ',' at line 1, column 2",
        ),
        (
            "trailing",
            "[1,2,]",
            "Expected another array element at line 1, column 6",
        ),
        (
            "bad_mid",
            "[1,tru,3]",
            "Invalid literal at line 1, column 7",
        ),
        (
            "bad_last",
            "[1,2,tru]",
            "Invalid literal at line 1, column 9",
        ),
        (
            "bad_first",
            "[tru,2,3]",
            "Invalid literal at line 1, column 5",
        ),
    ] {
        let jq = (
            Some(5),
            String::new(),
            format!("jq: parse error: {jq_error}\n"),
        );
        let path = dir.path().join(format!("{name}.json"));
        std::fs::write(&path, content)?;
        for filter in [
            "map(. + 1) | length",
            "map(. + 1) | .[0]",
            "map(.) | length",
        ] {
            let with_def = format!("{DEF}{filter}");
            // A document this small is read whole, so the machine reports jq's parse error.
            let machine_owned = run(&with_def, &path, None)?;
            assert_eq!(machine_owned, jq, "owned: {name} | {filter}");

            let machine_doc = run(
                &with_def,
                &path,
                Some(("SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES", "0")),
            )?;
            // Over document nodes the machine reads the document as the shipped route does,
            // except that `map(. + 1) | .[0]` runs `. + 1` on every element (#8582) and so reaches
            // the malformed one that the shipped route's lazy `.[0]` never parses (#725).
            let shipped_doc = run(filter, &path, None)?;
            let want = if filter == "map(. + 1) | .[0]" {
                &jq
            } else {
                &shipped_doc
            };
            assert_eq!(&machine_doc, want, "doc: {name} | {filter}");
        }
    }
    Ok(())
}

/// Deeply nested owned arrays (>384 levels) and shared DAGs (2^30 leaves if serialized) stay off
/// the re-index bridge across fused `map(...)` chains (#8377).
#[test]
fn map_chains_handle_deep_and_shared_owned_values_8377() -> Result<()> {
    for (prefix, want) in [
        ("reduce range(500) as $i (0; [.])", "1\n"),
        ("reduce range(100000) as $i (0; [.])", "1\n"),
        ("[1] | reduce range(30) as $_ (.; [., .])", "2\n"),
    ] {
        for tail in [
            "map(.) | length",
            "map(.) | .[0] | length",
            "map(.) | map(.) | length",
            "map(.) | first | length",
            "map(.) | last | length",
        ] {
            let program = format!("{DEF}def f: {tail}; {prefix} | f");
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
