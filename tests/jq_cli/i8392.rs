//! #8392: an error message that prints a shared value must not materialize the whole DAG.
//!
//! Building a doubling DAG with `reduce range(N) as $i (1.000; [., $i, .])` keeps only O(N)
//! memory through shared container storage, but `splits("a")?`, `add | type`, and other builtins
//! that reject or fold a container used to bridge the value through `to_json_for_reindex` (and
//! `to_owned_lossy`) just to format a 14-byte truncated error preview — hitting 1.5 GB at N=23-25.
//! Small-N expectations below were captured directly from `/usr/bin/jq` 1.7.1; N=30 verifies
//! constant-time, constant-memory completion over a 2^30-leaf DAG.

use anyhow::Result;

use crate::run_jq_full;

/// Exact parity against `/usr/bin/jq` 1.7.1 at small N (N=3) for the #8392 repros and every
/// direct-owned builtin path, including edge-case argument order and empty/non-string flags.
#[test]
fn shared_error_dump_matches_jq_1_7_1_at_small_n_8392() -> Result<()> {
    let cases: &[(&str, &str, &str, i32)] = &[
        (
            r#"reduce range(3) as $i (1.000; [., $i, .]) | splits("a")?"#,
            "",
            "",
            0,
        ),
        (
            r#"reduce range(3) as $i (1.000; [., $i, .]) | splits("a")"#,
            "",
            "jq: error (at <unknown>): array ([[[1.000,0,...) cannot be matched, as it is not a string\n",
            5,
        ),
        (
            "reduce range(3) as $i (1.000; [., $i, .]) | add | type",
            "",
            "jq: error (at <unknown>): array ([[1.000,0,1...) and number (2) cannot be added\n",
            5,
        ),
        ("[1, 2] | splits(empty)", "", "", 0),
        (
            r#"[1, 2] | splits(error("boom"))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            "[1, 2] | splits(123)",
            "",
            "jq: error (at <unknown>): array ([1,2]) cannot be matched, as it is not a string\n",
            5,
        ),
        (r#"[1, 2] | splits("a"; empty)"#, "[1,2]\n", "", 0),
        (r#"[1, 2] | split("a"; empty)"#, "[[1,2]]\n", "", 0),
        (
            r#"[1, 2] | splits("a"; 1)"#,
            "",
            "jq: error (at <unknown>): string (\"g\") and number (1) cannot be added\n",
            5,
        ),
        (
            r#"[1, 2] | split("a"; 1)"#,
            "",
            "jq: error (at <unknown>): string (\"g\") and number (1) cannot be added\n",
            5,
        ),
        (
            r#"[1, 2] | scan("a"; 1)"#,
            "",
            "jq: error (at <unknown>): string (\"g\") and number (1) cannot be added\n",
            5,
        ),
        (
            r#"[1, 2] | gsub("a"; "b"; 1)"#,
            "",
            "jq: error (at <unknown>): number (1) and string (\"g\") cannot be added\n",
            5,
        ),
        (
            r#"[1, 2] | sub("a"; "b"; 1)"#,
            "",
            "jq: error (at <unknown>): array ([1,2]) cannot be matched, as it is not a string\n",
            5,
        ),
        (
            r#"[1, 2] | sub("a"; error("boom"))"#,
            "",
            "jq: error (at <unknown>): array ([1,2]) cannot be matched, as it is not a string\n",
            5,
        ),
        (
            "[1, 2] | test(123)",
            "",
            "jq: error (at <unknown>): number not a string or array\n",
            5,
        ),
        (
            "[1, 2] | test([])",
            "",
            "jq: error (at <unknown>): array not a string or array\n",
            5,
        ),
        (
            r#"[1, 2] | test(["a"])"#,
            "",
            "jq: error (at <unknown>): array ([1,2]) cannot be matched, as it is not a string\n",
            5,
        ),
        (
            r#"[1, 2] | match("a"; error("boom"))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (r#"[1, 2] | match(error("boom"); empty)"#, "", "", 0),
        (
            r#"[1, 2] | scan(error("boom"); empty)"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | capture("a"; ("i", error("boom")))"#,
            "",
            "jq: error (at <unknown>): array ([1,2]) cannot be matched, as it is not a string\n",
            5,
        ),
        (
            r#"true | splits("a"; empty)"#,
            "",
            "jq: error (at <unknown>): boolean (true) has no length\n",
            5,
        ),
        (
            r#"{"a": 1} | splits("a"; empty)"#,
            "",
            "jq: error (at <unknown>): Cannot index object with object\n",
            5,
        ),
        (
            r#"[[1], 2] | join(",")"#,
            "",
            "jq: error (at <unknown>): string (\"\") and array ([1]) cannot be added\n",
            5,
        ),
        ("[[1], 2] | join(empty)", "", "", 0),
        (r#"{"a": 1, "b": 2} | join(",")"#, "\"1,2\"\n", "", 0),
        (
            r#"1 | join(",")"#,
            "",
            "jq: error (at <unknown>): Cannot iterate over number (1)\n",
            5,
        ),
        (
            "[[1], 2] | implode",
            "",
            "jq: error (at <unknown>): array ([1]) can't be imploded, unicode codepoint needs to be numeric\n",
            5,
        ),
        (
            r#"{"a": 1} | implode"#,
            "",
            "jq: error (at <unknown>): implode input must be an array\n",
            5,
        ),
        ("[65.9, 66] | implode", "\"AB\"\n", "", 0),
        (
            "[1, 2] | explode",
            "",
            "jq: error (at <unknown>): explode input must be a string\n",
            5,
        ),
        (
            "[1, 2] | ascii_downcase",
            "",
            "jq: error (at <unknown>): explode input must be a string\n",
            5,
        ),
        (
            "[1, 2] | tonumber",
            "",
            "jq: error (at <unknown>): array ([1,2]) cannot be parsed as a number\n",
            5,
        ),
        (
            "[1, 2] | fromjson",
            "",
            "jq: error (at <unknown>): array ([1,2]) only strings can be parsed\n",
            5,
        ),
        (
            "[1, 2] | utf8bytelength",
            "",
            "jq: error (at <unknown>): array ([1,2]) only strings have UTF-8 byte length\n",
            5,
        ),
        (
            "[1, 2] | floor",
            "",
            "jq: error (at <unknown>): array ([1,2]) number required\n",
            5,
        ),
        (
            r#"{"a": 1} | @csv"#,
            "",
            "jq: error (at <unknown>): object ({\"a\":1}) cannot be csv-formatted, only array\n",
            5,
        ),
        (
            "[[1]] | @csv",
            "",
            "jq: error (at <unknown>): array ([1]) is not valid in a csv row\n",
            5,
        ),
        (
            r#"{"a": 1} | @sh"#,
            "",
            "jq: error (at <unknown>): object ({\"a\":1}) can not be escaped for shell\n",
            5,
        ),
        ("range(1) | [] | add", "null\n", "", 0),
        ("range(1) | {} | add", "null\n", "", 0),
        (
            "range(1) | 1 | add",
            "",
            "jq: error (at <unknown>): Cannot iterate over number (1)\n",
            5,
        ),
        ("range(1) | {a: 1, b: 2} | add", "3\n", "", 0),
        ("first(range(1) | [1, 2] | add)", "3\n", "", 0),
        (
            r#"[[1], 2] | join(error("boom"))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (r#"first([1, 2] | join((",", "-")))"#, "\"1,2\"\n", "", 0),
        ("[1, 2] | test(empty)", "", "", 0),
        (
            r#"[1, 2] | test(error("boom"))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (r#"[1, 2] | test(empty; "i")"#, "", "", 0),
        (
            r#"[1, 2] | test(error("boom"); "i")"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (r#"[1, 2] | scan(empty; "i")"#, "", "", 0),
        (r#"[1, 2] | scan("a"; empty)"#, "", "", 0),
        (
            r#"[1, 2] | scan("a"; error("boom"))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | splits(error("boom"); empty)"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | splits("a"; error("boom"))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        // Outer-generator backtracking when the inner argument yields `empty`.
        (
            r#"[1, 2] | test(empty; ("i", error("boom")))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | match(empty; ("i", error("boom")))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | capture(empty; ("i", error("boom")))"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | scan(("a", error("boom")); empty)"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | sub(("a", error("boom")); "b"; empty)"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"[1, 2] | gsub(("a", error("boom")); "b"; empty)"#,
            "",
            "jq: error (at <unknown>): boom\n",
            5,
        ),
        (
            r#"label $out | ([1, 2] | test(empty; ("i", break $out))), "after""#,
            "",
            "",
            0,
        ),
        // `E?` is `try E catch empty`: catches `break $out` while preserving `halt_error`.
        (
            r#"label $out | ([1, 2] | splits(break $out)?), "after""#,
            "\"after\"\n",
            "",
            0,
        ),
        (
            r#"label $out | ([1, 2] | join(break $out)?), "after""#,
            "\"after\"\n",
            "",
            0,
        ),
        (
            r#"label $out | ([1, 2] | join((",", break $out))?), "after""#,
            "\"1,2\"\n\"after\"\n",
            "",
            0,
        ),
        (
            r#"label $out | ([1, 2] | splits(("a", break $out); empty)?), "after""#,
            "[1,2]\n\"after\"\n",
            "",
            0,
        ),
        ("[1, 2] | splits(halt_error(7))?", "", "[1,2]\n", 7),
        // Eager `[...]` collection over `eval_owned_input`'s direct builtin path.
        ("[1, 2] | [add]", "[3]\n", "", 0),
    ];

    for (program, want_out, want_err, want_code) in cases {
        let (stdout, stderr, code) = run_jq_full(&["-nc", program], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want_out, *want_err, *want_code),
            "program: `{program}`"
        );
    }
    Ok(())
}

/// Over a 2^30-leaf shared DAG (`N = 30`), every error-dumping builtin answers immediately in
/// constant memory with the exact truncated error message (never expanding the DAG).
#[test]
fn shared_dag_n30_error_messages_complete_in_constant_memory_8392() -> Result<()> {
    const DAG: &str = "reduce range(30) as $i (1.000; [., $i, .])";
    const DEF_DAG: &str = "def f($n): if $n == 0 then 1.000 else f($n - 1) | [., $n, .] end; f(30)";

    let cases: &[(String, &str, &str, i32)] = &[
        // The two issue #8392 repros (suppressed and unsuppressed).
        (format!(r#"{DAG} | splits("a")?"#), "", "", 0),
        (
            format!(r#"{DAG} | splits("a")"#),
            "",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) cannot be matched, as it is not a string\n",
            5,
        ),
        (
            format!("{DAG} | add | type"),
            "",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) and number (29) cannot be added\n",
            5,
        ),
        // Eager `[...]` collection route (`eval_owned_input` / `eval_owned_input_bridge`).
        (format!(r#"{DAG} | [splits("a")?]"#), "[]\n", "", 0),
        (format!("{DAG} | [add?]"), "[]\n", "", 0),
        (
            format!("{DAG} | [add]"),
            "",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) and number (29) cannot be added\n",
            5,
        ),
        (format!("{DAG} | [if length == 3 then .[1] else empty end]"), "[29]\n", "", 0),
        (
            format!(r#"{DAG} | [if length == 3 then error("stop") else empty end]"#),
            "",
            "jq: error (at <unknown>): stop\n",
            5,
        ),
        // Call-machine routed (`def f`) route, including prelude `_match_impl` path and nested `As`.
        (format!(r#"{DEF_DAG} | splits("a")?"#), "", "", 0),
        (
            format!("{DEF_DAG} | add | type"),
            "",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) and number (30) cannot be added\n",
            5,
        ),
        (format!(r#"{DEF_DAG} | "a" as $p | splits($p)?"#), "", "", 0),
        (
            format!(r#"{DEF_DAG} | "a" as $p | "i" as $f | splits($p; $f)?"#),
            "",
            "",
            0,
        ),
        (
            format!(r#"def id: .; {DEF_DAG} | splits(id | "a")?"#),
            "",
            "",
            0,
        ),
        // Variable / expression arguments, object `add`, and long-array `add` (> FOLD_FAST_ELEMENTS).
        (format!(r#"{DAG} | "a" as $p | splits($p)?"#), "", "", 0),
        (format!("{DAG} | splits(.[1] | tostring)?"), "", "", 0),
        (
            format!("{DAG} | {{a: ., b: 1}} | add"),
            "",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) and number (1) cannot be added\n",
            5,
        ),
        (
            format!("{DAG} | [., range(40)] | add"),
            "",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) and number (0) cannot be added\n",
            5,
        ),
        // Sibling container-rejecting builtins over the same 2^30 DAG.
        (format!(r#"{DAG} | test("a")?"#), "", "", 0),
        (format!(r#"{DAG} | match("a")?"#), "", "", 0),
        (format!(r#"{DAG} | capture("a")?"#), "", "", 0),
        (format!(r#"{DAG} | scan("a")?"#), "", "", 0),
        (format!(r#"{DAG} | sub("a"; "b")?"#), "", "", 0),
        (format!(r#"{DAG} | gsub("a"; "b")?"#), "", "", 0),
        (format!(r#"{DAG} | split("a"; "g")?"#), "", "", 0),
        (format!(r#"{DAG} | join(",")?"#), "", "", 0),
        (format!("{DAG} | implode?"), "", "", 0),
        (format!("{DAG} | explode?"), "", "", 0),
        (format!("{DAG} | tonumber?"), "", "", 0),
        (format!("{DAG} | fromjson?"), "", "", 0),
        (format!("{DAG} | utf8bytelength?"), "", "", 0),
        (format!("{DAG} | floor?"), "", "", 0),
        (format!("{DAG} | @csv?"), "", "", 0),
        (format!("{DAG} | @tsv?"), "", "", 0),
        (format!("{DAG} | @sh?"), "", "", 0),
        (
            format!("{DAG} | {{a: .}} | @csv"),
            "",
            "jq: error (at <unknown>): object ({\"a\":[[[[[[...) cannot be csv-formatted, only array\n",
            5,
        ),
    ];

    for (program, want_out, want_err, want_code) in cases {
        let (stdout, stderr, code) = run_jq_full(&["-nc", program], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want_out, *want_err, *want_code),
            "program: `{program}`"
        );
    }
    Ok(())
}
