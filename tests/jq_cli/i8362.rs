//! #8362: `transpose` over a document now streams plain RFC 8259 arrays of arrays (or `null` rows)
//! straight into the output columns without materializing row vectors or a throwaway
//! `ReindexedDoc`, and owned `transpose` moves uniquely owned rows instead of deep-cloning every
//! element while holding the input alive.
//!
//! Every expected jq output below was captured live from `/usr/bin/jq` (1.7.1, macOS arm64) with
//! `-c`. Each case runs across the shipped route (file and stdin) and the call machine (file and
//! stdin, confirming `taken` via `SUCCINCTLY_DEBUG_CALL_MACHINE_LOG`).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped, spawn_jq_with_env};

/// A recursive `def` that routes the program to the call machine without running.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

fn run_file(program: &str, input: &str, with_def: bool) -> Result<((String, String, i32), bool)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.json");
    std::fs::write(&path, input)?;
    let log = dir.path().join("decisions.log");
    let filter = if with_def {
        format!("{DEF}{program}")
    } else {
        program.to_string()
    };
    let file = path.to_string_lossy().into_owned();
    let (output, exit) = spawn_jq_with_env(
        &["-c", &filter, &file],
        "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG",
        &log,
        None,
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?.replace(&file, "<stdin>");
    let taken = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .any(|line| line == "taken");
    Ok(((stdout, stderr, exit), taken))
}

fn check_all_routes(rows: &[(&str, &str, &str, &str, i32)]) -> Result<()> {
    for (program, input, stdout, stderr, exit) in rows {
        let want = ((*stdout).to_string(), (*stderr).to_string(), *exit);
        let with_def = format!("{DEF}{program}");

        // Shipped over stdin
        let shipped_stdin = run_jq_shipped(&["-c", program], Some(input))?;
        assert_eq!(shipped_stdin, want, "shipped stdin: {program} on {input}");

        // Shipped over file (document streaming path)
        let (shipped_file, _) = run_file(program, input, false)?;
        assert_eq!(shipped_file, want, "shipped file: {program} on {input}");

        // Call machine over stdin (owned path)
        let machine_stdin = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(machine_stdin, want, "machine stdin: {program} on {input}");

        // Call machine over file (doc_leaf -> eval_alone -> streaming path)
        let (machine_file, taken) = run_file(program, input, true)?;
        assert_eq!(machine_file, want, "machine file: {program} on {input}");
        assert!(taken, "call machine did not take {program}");
    }
    Ok(())
}

/// Captured live from `/usr/bin/jq` 1.7.1 `-c`.
const PARITY_ROWS: &[(&str, &str, &str, &str, i32)] = &[
    // Uniform pairs (5 rows > UNIFORM_PROBE_ROWS to exercise pre-sizing)
    (
        "transpose",
        "[[1,2],[3,4],[5,6],[7,8],[9,10]]",
        "[[1,3,5,7,9],[2,4,6,8,10]]\n",
        "",
        0,
    ),
    // Ragged: short-then-long, long-then-short, empty rows
    (
        "transpose",
        "[[1],[2,3],[4,5,6]]",
        "[[1,2,4],[null,3,5],[null,null,6]]\n",
        "",
        0,
    ),
    (
        "transpose",
        "[[1,2,3],[4,5],[6]]",
        "[[1,4,6],[2,5,null],[3,null,null]]\n",
        "",
        0,
    ),
    (
        "transpose",
        "[[],[1,2],[]]",
        "[[null,1,null],[null,2,null]]\n",
        "",
        0,
    ),
    ("transpose", "[]", "[]\n", "", 0),
    ("transpose", "[[]]", "[]\n", "", 0),
    ("transpose", "[[],[]]", "[]\n", "", 0),
    // Null rows interleaved with ragged array rows
    (
        "transpose",
        "[null,[1,2],null,[3]]",
        "[[null,1,null,3],[null,2,null,null]]\n",
        "",
        0,
    ),
    // Number spellings, string escapes, surrogate pairs, booleans
    (
        "transpose",
        r#"[[1.0,-0.0,1e10],["a\nb\u0041\ud83d\ude00",true,false]]"#,
        "[[1.0,\"a\\nbA\u{1f600}\"],[-0.0,true],[1E+10,false]]\n",
        "",
        0,
    ),
    // Duplicate keys inside cell objects (declined by plain reader -> general route)
    (
        "transpose",
        r#"[[{"a":1,"a":2}],[{"a":3}]]"#,
        "[[{\"a\":2},{\"a\":3}]]\n",
        "",
        0,
    ),
    // Object outer input (declined by plain reader -> general route)
    (
        "transpose",
        r#"{"x":[1,2],"y":[3]}"#,
        "[[1,3],[2,null]]\n",
        "",
        0,
    ),
    // Non-array input & non-array rows
    (
        "transpose",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
    ),
    (
        "transpose",
        r#"[[1],"ab"]"#,
        "",
        "jq: error (at <stdin>:0): Cannot index string with number\n",
        5,
    ),
    (
        "transpose",
        r#"[{"a":1,"a":2},[3]]"#,
        "",
        "jq: error (at <stdin>:0): Cannot index object with number\n",
        5,
    ),
    (
        "transpose",
        "[[1],true]",
        "",
        "jq: error (at <stdin>:0): boolean (true) has no length\n",
        5,
    ),
    ("transpose?", r#"[[1],"ab"]"#, "", "", 0),
    (
        "try transpose catch .",
        r#"[[1],"ab"]"#,
        "\"Cannot index string with number\"\n",
        "",
        0,
    ),
    // Owned transpose: shared rows, shared outer matrix, freshly constructed matrix
    (
        ". as $x | [$x, $x] | transpose",
        "[1,2,3]",
        "[[1,1],[2,2],[3,3]]\n",
        "",
        0,
    ),
    (
        ". as $m | [$m, ($m | transpose)]",
        "[[1,2],[3,4]]",
        "[[[1,2],[3,4]],[[1,3],[2,4]]]\n",
        "",
        0,
    ),
    (
        "[range(10) | [., . + 1]] | transpose",
        "null",
        "[[0,1,2,3,4,5,6,7,8,9],[1,2,3,4,5,6,7,8,9,10]]\n",
        "",
        0,
    ),
    (
        "transpose | [length, (.[0] | length), .[0][0], .[0][-1], .[1][0], .[1][-1]]",
        "[[1,2],[3,4],[5,6],[7,8],[9,10]]",
        "[2,5,1,9,2,10]\n",
        "",
        0,
    ),
    (
        "[[1,2],[3]] | transpose?",
        "null",
        "[[1,3],[2,null]]\n",
        "",
        0,
    ),
    (
        "[[1,2],[3]] | (transpose | to_entries)",
        "null",
        "[{\"key\":0,\"value\":[1,3]},{\"key\":1,\"value\":[2,null]}]\n",
        "",
        0,
    ),
    (r#"[[1],"ab"] | transpose?"#, "null", "", "", 0),
    (
        r#"[[1],"ab"] | transpose"#,
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot index string with number\n",
        5,
    ),
    (
        "[null,[1,2]] | transpose",
        "null",
        "[[null,1],[null,2]]\n",
        "",
        0,
    ),
];

#[test]
fn streaming_and_owned_transpose_match_jq_8362() -> Result<()> {
    check_all_routes(PARITY_ROWS)
}

#[test]
fn streaming_transpose_presize_and_skewed_matrix_8362() -> Result<()> {
    // 500 pairs (exercises UNIFORM_PROBE_ROWS exact pre-sizing on document path).
    let pairs = format!(
        "[{}]",
        (0..500)
            .map(|i| format!("[{i},{}]", i + 1))
            .collect::<Vec<_>>()
            .join(",")
    );
    check_all_routes(&[(
        "transpose | [length, (.[0] | length), .[0][0], .[0][-1], .[1][0], .[1][-1]]",
        &pairs,
        "[2,500,0,499,1,500]\n",
        "",
        0,
    )])?;

    // 4 uniform rows followed by a large object row (exercises shrink_to_fit after over-estimate).
    let big_obj = (0..64)
        .map(|i| format!("\"k{i}\":{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let skewed = format!("[[1],[2],[3],[4],[{{{big_obj}}}]]");
    check_all_routes(&[(
        "transpose | [length, (.[0] | length), .[0][0], (.[0][4] | length)]",
        &skewed,
        "[1,5,1,64]\n",
        "",
        0,
    )])?;

    Ok(())
}

#[test]
fn streaming_transpose_malformed_and_ragged_refusal_8362() -> Result<()> {
    // Malformed delimiters and lone surrogates are declined by the plain reader and rejected.
    for bad in ["[[1,,2]]", "[[1,2,]]", "[[1,2],]", r#"[["\ud800"]]"#] {
        let (_, _, code) = run_jq_shipped(&["-c", "transpose"], Some(bad))?;
        assert_ne!(code, 0, "shipped stdin should reject {bad}");
        let ((_, _, file_code), _) = run_file("transpose", bad, false)?;
        assert_ne!(file_code, 0, "shipped file should reject {bad}");
        let ((_, _, mach_code), _) = run_file("transpose", bad, true)?;
        assert_ne!(mach_code, 0, "machine file should reject {bad}");
    }

    // Large ragged inputs in BOTH orders (wide row first, wide row last) refuse with the exact
    // uncatchable ResourceLimit error across shipped & machine, file & stdin, and through ? / try.
    let zeros = vec!["0"; 2000].join(",");
    let empties = vec!["[]"; 2000].join(",");
    let wide_first = format!("[[{zeros}],{empties}]");
    let wide_last = format!("[{empties},[{zeros}]]");
    // Boundary case: row 0 + 1023 empty rows sits at TRANSPOSE_FREE_CELLS (1024 * 1024), and the
    // final full-width row crosses the cap (1024 * 1025 > 1_048_576 while 16 * (2048 + 1025) is
    // far smaller) without adding a column or padding a short row.
    let zeros_1024 = vec!["0"; 1024].join(",");
    let empties_1023 = vec!["[]"; 1023].join(",");
    let full_width_cross = format!("[[{zeros_1024}],{empties_1023},[{zeros_1024}]]");
    for ragged in [&wide_first, &wide_last, &full_width_cross] {
        for prog in [
            "transpose | length",
            "transpose?",
            r#"try transpose catch "c""#,
        ] {
            let (out, err, code) = run_jq_shipped(&["-c", prog], Some(ragged))?;
            assert_eq!(code, 5, "shipped stdin {prog}: out={out:?} err={err:?}");
            assert!(
                err.contains("transpose: maximum output size exceeded"),
                "shipped stdin {prog}: {err:?}"
            );

            let with_def = format!("{DEF}{prog}");
            let (out, err, code) = run_jq_full(&["-c", &with_def], Some(ragged))?;
            assert_eq!(code, 5, "machine stdin {prog}: out={out:?} err={err:?}");
            assert!(
                err.contains("transpose: maximum output size exceeded"),
                "machine stdin {prog}: {err:?}"
            );

            let ((out, err, code), _) = run_file(prog, ragged, false)?;
            assert_eq!(code, 5, "shipped file {prog}: out={out:?} err={err:?}");
            assert!(
                err.contains("transpose: maximum output size exceeded"),
                "shipped file {prog}: {err:?}"
            );

            let ((out, err, code), taken) = run_file(prog, ragged, true)?;
            assert!(taken, "call machine did not take {prog}");
            assert_eq!(code, 5, "machine file {prog}: out={out:?} err={err:?}");
            assert!(
                err.contains("transpose: maximum output size exceeded"),
                "machine file {prog}: {err:?}"
            );
        }
    }
    Ok(())
}

/// Library-level check (#1755, #2262): when a malformed semi-indexed JSON buffer is passed
/// directly to `eval_with_cursor`, `transpose` declines the plain path and surfaces the exact
/// delimiter / UTF-8 decode errors rather than skipping them.
#[test]
fn library_transpose_preserves_decode_and_delimiter_errors_8362() {
    use succinctly::jq::eval_generic::{eval_with_cursor, GenericResult};
    use succinctly::jq::parse;
    use succinctly::json::JsonIndex;
    use succinctly::yaml::YamlIndex;

    let expr = parse("transpose").expect("parse transpose");
    let expr_opt = parse("transpose?").expect("parse transpose?");
    for bad in [&b"[[1,,2]]"[..], &b"[[1,2,]]"[..], &b"[[\"\xff\"]]"[..]] {
        let index = JsonIndex::build(bad);
        let root = index.root(bad);
        let res = eval_with_cursor(&expr, root);
        assert!(
            matches!(res, GenericResult::Error(_)),
            "expected Error for {bad:?}, got {res:?}"
        );
        // Decode / malformed delimiter errors are uncatchable, so `transpose?` still raises.
        let res_opt = eval_with_cursor(&expr_opt, root);
        assert!(
            matches!(res_opt, GenericResult::Error(_)),
            "expected Error for transpose? on {bad:?}, got {res_opt:?}"
        );
    }

    // YAML cursor uses the default `DocumentCursor::plain_transpose_jq` (`None`) and falls back
    // to materializing once + moving rows.
    let yaml = b"- [1, 2]\n- [3]\n";
    let yindex = YamlIndex::build(yaml).expect("yaml index");
    let yroot = yindex.root(yaml).first_child().expect("yaml doc root");
    let yres = eval_with_cursor(&expr, yroot);
    assert!(
        matches!(yres, GenericResult::Owned(ref v) if v.to_json() == "[[1,3],[2,null]]"),
        "expected [[1,3],[2,null]] for YAML transpose, got {yres:?}"
    );
}
