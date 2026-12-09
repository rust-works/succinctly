//! #8408: `[...]` collectors (`[.[]]`, `[.[] | select(...)]`, ...) followed by chainable stages
//! (`| length`, `| .[0]`, `| .[:5]`, `| first`, `| last`, `| map(...)`) over a document node fuse
//! into one over-node leaf so the shipped evaluator keeps the `LazySeq` lazy instead of
//! materializing every element at the leaf boundary. When a collector does materialize
//! (`[.[]] as $x | .[7]`), `#8251` root-sharing is preserved and the post-switch loop clones
//! sequential direct children from the materialized root.
//!
//! Every expected output and error message was captured from `/usr/bin/jq` 1.7.1 (macOS arm64).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` that routes the program onto the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(input_json, filter, stdout, error_suffix, exit_code)` — every row matches `/usr/bin/jq` 1.7.1.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    ("[1,2,3]", "[.[]] | length", "3\n", "", 0),
    ("[]", "[.[]] | length", "0\n", "", 0),
    ("[10,20,30]", "[.[]] | .[0]", "10\n", "", 0),
    ("[10,20,30]", "[.[]] | .[-1]", "30\n", "", 0),
    ("[10,20,30,40]", "[.[]] | .[:2]", "[10,20]\n", "", 0),
    ("[10,20,30]", "[.[]] | first", "10\n", "", 0),
    ("[10,20,30]", "[.[]] | last", "30\n", "", 0),
    ("[]", "[.[]] | .[0]", "null\n", "", 0),
    ("[]", "[.[]] | first", "null\n", "", 0),
    ("[]", "[.[]] | last", "null\n", "", 0),
    (r#"{"a":1,"b":2}"#, "[.[]] | length", "2\n", "", 0),
    (r#"{"a":1,"b":2}"#, "[.[]] | .[0]", "1\n", "", 0),
    (
        "null",
        "[.[]] | length",
        "",
        "Cannot iterate over null (null)",
        5,
    ),
    (
        "1",
        "[.[]] | length",
        "",
        "Cannot iterate over number (1)",
        5,
    ),
    (
        r#""abc""#,
        "[.[]] | length",
        "",
        r#"Cannot iterate over string ("abc")"#,
        5,
    ),
    (
        "true",
        "[.[]] | length",
        "",
        "Cannot iterate over boolean (true)",
        5,
    ),
    ("[1,2,3,4]", "[.[] | select(. > 2)] | length", "2\n", "", 0),
    ("[1,2,3,4]", "[.[] | select(. > 2)] | .[0]", "3\n", "", 0),
    ("[1,2,3]", "[.[]] | map(. + 1) | length", "3\n", "", 0),
    ("[1,2,3]", "[.[]] | map(. + 1) | .[0]", "2\n", "", 0),
    ("[1,2,3]", "[.[]] | empty", "", "", 0),
    (
        "[1,2,3]",
        "[.[]] | .a",
        "",
        r#"Cannot index array with string "a""#,
        5,
    ),
    ("[1,2,3]", "[.[]] | .a?", "", "", 0),
    (
        "[1,2,3]",
        ". as $x | [.[]] | . + $x",
        "[1,2,3,1,2,3]\n",
        "",
        0,
    ),
    ("[10,20,30]", "[.[]] | length | d(0)", "3\n", "", 0),
    ("[10,20,30]", "[.[]] | .[0] | d(0)", "10\n", "", 0),
    (
        "[10,20,30]",
        "def length: 99; [.[]] | length",
        "99\n",
        "",
        0,
    ),
    ("[10,20,30]", "def first: 99; [.[]] | first", "99\n", "", 0),
    ("[10,20,30]", "def last: 99; [.[]] | last", "99\n", "", 0),
    ("[[1,2],[3,4]]", "[.[]] as $x | .[1]", "[3,4]\n", "", 0),
    (
        "[[1,2],[3,4]]",
        "[.[]] as $x | ($x | length) + .[0][0] + .[1][1]",
        "7\n",
        "",
        0,
    ),
];

/// Runs each row over an owned value (stdin), over a document file via the machine, and over the
/// shipped evaluator; all three match jq 1.7.1.
#[test]
fn array_chains_match_jq_on_owned_and_file_inputs_8408() -> Result<()> {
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

/// Over a large array file (past the document-node threshold), `[.[]] | length`, `[.[]] | .[0]`,
/// `[.[]] | .[:5]`, and `[.[]] as $x | .[7]` match the shipped route identically.
#[test]
fn array_chains_over_large_file_match_shipped_8408() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("pairs.json");
    let mut json = String::from("[");
    for i in 0..40_000usize {
        if i > 0 {
            json.push(',');
        }
        use std::fmt::Write;
        let _ = write!(json, "[{i},{}]", i + 1);
    }
    json.push_str("]\n");
    std::fs::write(&path, json)?;

    for (filter, want) in [
        ("[.[]] | length", "40000\n"),
        ("[.[]] | .[0]", "[0,1]\n"),
        ("[.[]] | .[-1]", "[39999,40000]\n"),
        ("[.[]] | .[:2]", "[[0,1],[1,2]]\n"),
        ("[.[]] | first", "[0,1]\n"),
        ("[.[]] | last", "[39999,40000]\n"),
        ("[.[]] as $x | .[7]", "[7,8]\n"),
        (
            "[.[]] as $x | ($x | length) + .[0][0] + .[39999][1]",
            "80000\n",
        ),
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

        // The program without the `def`, which the shipped evaluators run:
        // `SUCCINCTLY_CALL_MACHINE=0` no longer turns the machine off in jq mode (#7977 step 11),
        // so it compared the machine with itself (#8582).
        let shipped = std::process::Command::new(crate::succinctly_bin())
            .args(["jq", "-c", filter])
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
/// `def`, since `SUCCINCTLY_CALL_MACHINE=0` no longer turns the machine off in jq mode).
#[test]
fn array_chains_over_malformed_json_match_jq_or_the_shipped_route_8408() -> Result<()> {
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
        for filter in ["[.[]] | length", "[.[]] | .[0]", "[.[]] | .[:2]"] {
            let with_def = format!("{DEF}{filter}");
            // A document this small is read whole, so the machine reports jq's parse error.
            let machine_owned = run(&with_def, &path, None)?;
            assert_eq!(machine_owned, jq, "owned: {name} | {filter}");

            let machine_doc = run(
                &with_def,
                &path,
                Some(("SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES", "0")),
            )?;
            // Over document nodes the machine reads the document as the shipped route does.
            let shipped_doc = run(filter, &path, None)?;
            assert_eq!(machine_doc, shipped_doc, "doc: {name} | {filter}");
        }
    }
    Ok(())
}
