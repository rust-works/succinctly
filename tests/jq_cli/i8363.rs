//! #8363 & #8358: `paths`, `leaf_paths`, `[paths]`, and `[leaf_paths]` over a document read
//! through the index without materializing the document root upfront (`DocPathWalk` for bare
//! streaming `paths`/`leaf_paths`, `over_node` + `eval_owned_direct_builtin` for collected
//! `[paths]`/`[leaf_paths]`), and `length` answers directly via `FastLeaf::Length`.
//!
//! Every jq-mode expected output was captured live from `/usr/bin/jq` (1.7.1-apple, macOS arm64)
//! with `-c`. `leaf_paths` is a succinctly extension (removed in jq 1.7) verified for parity
//! across the call machine (document & value routes) and shipped evaluators.

use std::process::Command;

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped, spawn_with_signal_retry, succinctly_bin};

/// A recursive `def` the program never calls: its presence hands the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";
const DOCUMENT_NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";
const COLLECTED: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES";
const MEMORY_LIMIT: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// Run `succinctly jq -c <DEF><program>` over `input` in a file with `DOCUMENT_NODES=0` so small
/// test inputs always exercise the cursor-backed document route. Returns
/// `(stdout, stderr, exit_code, doc_log)`.
fn run_over_file_doc(program: &str, input: &str) -> Result<((String, String, i32), String)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.json");
    std::fs::write(&path, input)?;
    let doc_log = dir.path().join("document.log");
    let with_def = format!("{DEF}{program}");
    let file = path.to_string_lossy().into_owned();
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&doc_log);
            let mut cmd = Command::new(succinctly_bin());
            cmd.args(["jq", "-c", &with_def, &file])
                .env("LC_ALL", "C")
                .env(DOCUMENT_NODES, "0")
                .env(DOCUMENT_LOG, &doc_log);
            cmd
        },
        None,
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?.replace(&file, "<stdin>");
    let log = std::fs::read_to_string(&doc_log).unwrap_or_default();
    Ok(((stdout, stderr, exit), log))
}

/// Parity with `/usr/bin/jq` 1.7.1 across shipped, call-machine value (stdin), and call-machine
/// document (file with `DOCUMENT_NODES=0`) routes, confirming each runs over the document index.
#[test]
fn paths_and_collected_paths_over_document_match_jq_8363() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        (
            "paths | length",
            r#"[1,[2,[3,[]]],{"a":{"b":null},"":{}}]"#,
            "1\n1\n2\n2\n3\n3\n1\n2\n3\n2\n",
        ),
        (
            "[paths] | length",
            r#"[1,[2,[3,[]]],{"a":{"b":null},"":{}}]"#,
            "10\n",
        ),
        (
            "paths | length",
            r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#,
            "1\n1\n2\n",
        ),
        (
            "[paths] | length",
            r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#,
            "3\n",
        ),
        (
            "paths",
            r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#,
            "[\"a\"]\n[\"b\"]\n[\"b\",0]\n",
        ),
        ("paths | length", "[]", ""),
        ("paths | length", "{}", ""),
        ("paths | length", "null", ""),
        ("paths | length", "1", ""),
        ("[paths] | length", "[]", "0\n"),
        ("[paths] | length", "{}", "0\n"),
        ("[paths] | length", "null", "0\n"),
        ("paths | length", "[[], [1, []], {}]", "1\n1\n2\n2\n1\n"),
        ("[paths] | length", "[[], [1, []], {}]", "5\n"),
        ("first(paths)", r#"{"x":[1,2],"y":{"z":3}}"#, "[\"x\"]\n"),
        (
            "[limit(3; paths)]",
            r#"{"x":[1,2],"y":{"z":3}}"#,
            "[[\"x\"],[\"x\",0],[\"x\",1]]\n",
        ),
        (
            "walk(.) | [paths] | length",
            r#"{"x":[1,2],"y":{"z":3}}"#,
            "5\n",
        ),
        (
            "try (true | length) catch .",
            "null",
            "\"boolean (true) has no length\"\n",
        ),
        (
            r#"[-1, 0, 1, -2.5, "é🎉", [], [1,2], {}, {"a":1}, null] | map(length)"#,
            "null",
            "[1,0,1,2.5,2,0,2,0,1,0]\n",
        ),
    ];

    for &(program, input, want_out) in rows {
        let want = (want_out.to_string(), String::new(), 0);
        let with_def = format!("{DEF}{program}");

        let shipped = run_jq_shipped(&["-c", &with_def], Some(input))?;
        assert_eq!(shipped, want, "shipped: {program} on {input}");

        let machine_stdin = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(machine_stdin, want, "machine stdin: {program} on {input}");

        let (machine_file, doc_log) = run_over_file_doc(program, input)?;
        assert_eq!(machine_file, want, "machine file: {program} on {input}");
        assert!(
            doc_log.lines().any(|line| line == "document"),
            "expected over-document run for `{program}` on `{input}`, got log: {doc_log:?}"
        );
    }

    Ok(())
}

/// `leaf_paths | length`, `[leaf_paths] | length`, and `first(leaf_paths)` over documents match
/// the shipped evaluator on nested containers, empty containers, scalars, and duplicate keys.
#[test]
fn leaf_paths_over_document_matches_shipped_8363() -> Result<()> {
    let cases: &[(&str, &str)] = &[
        (
            "leaf_paths | length",
            r#"[1,[2,[3,[]]],{"a":{"b":null},"":{}}]"#,
        ),
        (
            "[leaf_paths] | length",
            r#"[1,[2,[3,[]]],{"a":{"b":null},"":{}}]"#,
        ),
        ("leaf_paths", r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#),
        ("leaf_paths | length", r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#),
        (
            "[leaf_paths] | length",
            r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#,
        ),
        ("leaf_paths | length", "[]"),
        ("leaf_paths | length", "{}"),
        ("leaf_paths | length", "null"),
        ("[leaf_paths] | length", "[]"),
        ("leaf_paths", "[[], [1, []], {}]"),
        ("first(leaf_paths)", r#"{"x":[1,2],"y":{"z":3}}"#),
        (
            "walk(.) | [leaf_paths] | length",
            r#"{"x":[1,2],"y":{"z":3}}"#,
        ),
    ];

    for &(program, input) in cases {
        let with_def = format!("{DEF}{program}");
        let shipped = run_jq_shipped(&["-c", &with_def], Some(input))?;
        let machine_stdin = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(
            machine_stdin, shipped,
            "machine stdin: {program} on {input}"
        );

        let (machine_file, doc_log) = run_over_file_doc(program, input)?;
        assert_eq!(machine_file, shipped, "machine file: {program} on {input}");
        assert!(
            doc_log.lines().any(|line| line == "document"),
            "expected over-document run for `{program}` on `{input}`, got log: {doc_log:?}"
        );
    }

    Ok(())
}

/// Malformed delimiters and structurally malformed keys raise decode failures (exit 5,
/// uncatchable by `try`) on the cursor-backed document route just as on the shipped route, while
/// undecodable string keys (#1642) match shipped `collect_paths_generic`.
#[test]
fn doc_path_walk_handles_malformed_delimiters_and_undecodable_keys_8363() -> Result<()> {
    for (program, bad) in [
        ("paths", "[,]"),
        ("leaf_paths", "[,]"),
        ("[paths]", "[,]"),
        ("paths", "{,}"),
        ("leaf_paths", "{,}"),
        ("[paths]", "{,}"),
        ("paths", "[,1]"),
        ("paths", "[1,,2]"),
        ("leaf_paths", "[1,,2]"),
        ("[paths]", "[1,,2]"),
        ("paths", "[1,2,]"),
        ("[paths]", "[1,2,]"),
        ("paths", r#"{"a":1,"b"}"#),
        ("leaf_paths", r#"{"a":1,"b"}"#),
        ("[paths]", r#"{"a":1,"b"}"#),
        ("paths", r#"{"a":1,,}"#),
        ("paths", r#"{"a":{,}}"#),
        ("leaf_paths", r#"{"a":[[,]]}"#),
        ("try paths catch \"caught\"", "[,]"),
        ("try paths catch \"caught\"", r#"{"a":1,"b"}"#),
    ] {
        let ((_, stderr, exit), doc_log) = run_over_file_doc(program, bad)?;
        assert_eq!(
            exit, 5,
            "`{program}` on `{bad}` should fail with exit 5, stderr={stderr:?}"
        );
        assert!(
            doc_log.lines().any(|line| line == "document"),
            "expected over-document run for `{program}` on `{bad}`, got log: {doc_log:?}"
        );
    }

    // #1642: undecodable string keys agree with shipped `collect_paths_generic`.
    for doc in [r#"{"a\q":1,"b":2}"#, r#"{"\uD800":1}"#] {
        for program in ["paths", "leaf_paths", "[paths] | length"] {
            let shipped = run_jq_full(&["-c", program], Some(doc))?;
            let (machine_file, doc_log) = run_over_file_doc(program, doc)?;
            assert_eq!(machine_file, shipped, "{program} on {doc}");
            assert!(
                doc_log.lines().any(|line| line == "document"),
                "expected over-document run for `{program}` on `{doc}`, got log: {doc_log:?}"
            );
        }
    }

    Ok(())
}

/// #8382 + #8363: `DocPathWalk` enforces the run-wide path-walk collected bound over a document
/// cursor (`DOCUMENT_NODES=0`) identically to `PathWalk`.
#[test]
fn doc_path_walk_enforces_collected_bound_8363() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input_path = dir.path().join("deep.json");
    let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
    std::fs::write(&input_path, &deep)?;
    let file = input_path.to_string_lossy().into_owned();
    let doc_log = dir.path().join("document.log");

    let held = format!("{DEF}[range(5) as $i | paths | [.]] | length");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&doc_log);
            let mut cmd = Command::new(succinctly_bin());
            cmd.args(["jq", "-c", &held, &file])
                .env("LC_ALL", "C")
                .env(DOCUMENT_NODES, "0")
                .env(DOCUMENT_LOG, &doc_log)
                .env(MEMORY_LIMIT, (2_u64 << 30).to_string())
                .env(COLLECTED, "10000");
            cmd
        },
        None,
    )?;
    assert_eq!(exit, 5);
    assert_eq!(String::from_utf8(output.stdout)?, "");
    assert!(String::from_utf8(output.stderr)?.contains("memory limit exceeded"));
    assert!(std::fs::read_to_string(&doc_log)?
        .lines()
        .any(|line| line == "document"));

    let unheld = format!("{DEF}[range(5) as $i | paths | length] | add");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&doc_log);
            let mut cmd = Command::new(succinctly_bin());
            cmd.args(["jq", "-c", &unheld, &file])
                .env("LC_ALL", "C")
                .env(DOCUMENT_NODES, "0")
                .env(DOCUMENT_LOG, &doc_log)
                .env(MEMORY_LIMIT, (2_u64 << 30).to_string())
                .env(COLLECTED, "10000");
            cmd
        },
        None,
    )?;
    assert_eq!(exit, 0);
    assert_eq!(String::from_utf8(output.stdout)?, "56625\n");
    assert!(std::fs::read_to_string(&doc_log)?
        .lines()
        .any(|line| line == "document"));

    Ok(())
}

/// #8363 review: `FastLeaf::Length` must stay disabled when `Code::identities` is true so
/// `NumberLiteral` results keep exact `jv_identical` identity semantics (fresh identity for
/// positive `1.50`, promoted identity for negative `-1.50`).
#[test]
fn fast_leaf_length_preserves_number_literal_identity_8363() -> Result<()> {
    for (program, input, want_exit, want_out) in [
        (
            "(.a | length) as $x | path(.a | $x)",
            r#"{"a":1.50}"#,
            5,
            "",
        ),
        (
            "(.a | length) as $x | [$x] | path(.[0] | $x)",
            r#"{"a":-1.50}"#,
            0,
            "[0]\n",
        ),
        (
            "(.a | length) as $x | [$x] | path(.[0] | $x)",
            r#"{"a":1.50}"#,
            0,
            "[0]\n",
        ),
    ] {
        let with_def = format!("{DEF}{program}");
        let (out, err, code) = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(
            (out.as_str(), code),
            (want_out, want_exit),
            "machine: {program} on {input}, stderr={err:?}"
        );
        if want_exit == 5 {
            assert!(
                err.contains("Invalid path expression"),
                "machine: {program} on {input}, stderr={err:?}"
            );
        }
        let shipped = run_jq_shipped(&["-c", &with_def], Some(input))?;
        assert_eq!((out, err, code), shipped, "parity: {program} on {input}");
    }
    Ok(())
}

/// #8358 review: `collect_paths_owned_direct` uses a two-tier sharing probe so a shared DAG
/// hidden behind > `BRIDGE_PROBE_NODES` unshared distinct nodes (`[[range(5000)], DAG]`) still
/// falls back to `owned_bridge` -> `shared_value_ask` and is refused at the memory limit instead
/// of expanding 2^N paths unguarded.
#[test]
fn shared_dag_behind_wide_sibling_respects_memory_limit_8358() -> Result<()> {
    const BRIDGE_BUDGET: &str = "SUCCINCTLY_DEBUG_BRIDGE_TEXT_BUDGET";
    for (program, budget) in [
        (
            "[[range(5000)], (reduce range(20) as $i (0; [., .]))] | [paths] | length",
            Some("0"),
        ),
        (
            "def r: if false then r else . end; [[range(5000)], (reduce range(20) as $i (0; [., .]))] | [paths] | length",
            Some("0"),
        ),
        (
            "def r: if false then r else . end; [[range(5000)], (reduce range(30) as $i (0; [., .]))] | [paths] | length",
            None,
        ),
    ] {
        let (output, exit) = spawn_with_signal_retry(
            || {
                let mut cmd = Command::new(succinctly_bin());
                cmd.args(["jq", "-nc", program])
                    .env("LC_ALL", "C")
                    .env(MEMORY_LIMIT, (16_u64 << 20).to_string());
                if let Some(b) = budget {
                    cmd.env(BRIDGE_BUDGET, b);
                }
                cmd
            },
            None,
        )?;
        assert_eq!(exit, 5, "{program}");
        assert_eq!(String::from_utf8(output.stdout)?, "", "{program}");
        let stderr = String::from_utf8(output.stderr)?;
        assert!(
            stderr.contains("memory limit exceeded"),
            "{program}: stderr={stderr:?}"
        );
    }
    Ok(())
}
