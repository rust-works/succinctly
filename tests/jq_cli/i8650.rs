//! #8650: win back early-stop speed on `map(select(.k == v)) | first` (and siblings) in jq mode
//! via a semi-index object-or-null structural tag check and wider `expr_is_inert`, without
//! diverging from `/usr/bin/jq` 1.7.1.
//!
//! Every expected stdout, stderr, and exit code below was captured from `/usr/bin/jq` 1.7.1
//! (macOS arm64) with `-c`.

use anyhow::Result;

use crate::{run_jq_full, run_jq_interleaved};

const INDEX_NUM_K: &str = "jq: error (at <stdin>:0): Cannot index number with string \"k\"\n";
const INDEX_STR_K: &str = "jq: error (at <stdin>:0): Cannot index string with string \"k\"\n";
const INDEX_ARR_K: &str = "jq: error (at <stdin>:0): Cannot index array with string \"k\"\n";
const INDEX_BOOL_K: &str = "jq: error (at <stdin>:0): Cannot index boolean with string \"k\"\n";
const INDEX_NUM_B: &str = "jq: error (at <stdin>:0): Cannot index number with string \"b\"\n";
const ADD_ERR: &str = "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n";

/// `(program, input, stdout, stderr, exit_code)` — all captured from `/usr/bin/jq` 1.7.1.
const FIDELITY_ROWS: &[(&str, &str, &str, &str, i32)] = &[
    // All-object and object-or-null arrays (early-stop eligible in jq mode)
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},{"k":2}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "map(select(.k == 1)) | .[0]",
        r#"[{"k":1},{"k":2}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},null]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[null,{"k":1}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{},{"k":1}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "map(select(.k == 99)) | first",
        r#"[{"k":1},{"k":2}]"#,
        "null\n",
        "",
        0,
    ),
    ("map(select(.k == 1)) | first", "[]", "null\n", "", 0),
    (
        "first(map(select(.k == 1)) | .[])",
        r#"[{"k":1},null,{"k":2}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "limit(1; map(select(.k == 1)) | .[])",
        r#"[{"k":1},null,{"k":2}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "nth(0; map(select(.k == 1)) | .[])",
        r#"[{"k":1},null,{"k":2}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    ("map(.k) | first", r#"[{"k":1},null]"#, "1\n", "", 0),
    ("map(.k) | .[0]", r#"[null,{"k":1}]"#, "null\n", "", 0),
    (
        r#"map(select(.a == "x" and .b == true)) | first"#,
        r#"[{"a":"x","b":true},{"a":"y","b":false},null]"#,
        "{\"a\":\"x\",\"b\":true}\n",
        "",
        0,
    ),
    (
        "map(select(.a == 1 or .b == 2)) | first",
        r#"[{"a":0,"b":2},null]"#,
        "{\"a\":0,\"b\":2}\n",
        "",
        0,
    ),
    (
        "map(select(.a == 1) | .b) | first",
        r#"[{"a":1,"b":42},{"a":2,"b":99}]"#,
        "42\n",
        "",
        0,
    ),
    (
        r#"map(.k // "fallback") | first"#,
        r#"[{},{"k":1}]"#,
        "\"fallback\"\n",
        "",
        0,
    ),
    (
        "map(if .k == 1 then .v else empty end) | first",
        r#"[{"k":1,"v":"ok"},null]"#,
        "\"ok\"\n",
        "",
        0,
    ),
    (
        "map(.k) | map(type) | first",
        r#"[{"k":1},null]"#,
        "\"number\"\n",
        "",
        0,
    ),
    // Mixed-type arrays (must still raise, matching jq 1.7.1)
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "map(select(.k == 1)) | .[0]",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "first(map(select(.k == 1)) | .[])",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "limit(1; map(select(.k == 1)) | .[])",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "nth(0; map(select(.k == 1)) | .[])",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},"x"]"#,
        "",
        INDEX_STR_K,
        5,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},[]]"#,
        "",
        INDEX_ARR_K,
        5,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},true]"#,
        "",
        INDEX_BOOL_K,
        5,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},false]"#,
        "",
        INDEX_BOOL_K,
        5,
    ),
    (
        "map(select(.k == 1)) | first",
        r#"[{"k":1},nan]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    ("map(.k) | first", r#"[{"k":1},2]"#, "", INDEX_NUM_K, 5),
    ("map(.k) | .[0]", r#"[{"k":1},"x"]"#, "", INDEX_STR_K, 5),
    // Multi-hop `.a.b` and chained `map(.a) | map(.b)` (must still raise when `.a` is non-object)
    (
        "map(select(.a.b == 1)) | first",
        r#"[{"a":{"b":1}},{"a":2}]"#,
        "",
        INDEX_NUM_B,
        5,
    ),
    (
        "map(.a.b) | first",
        r#"[{"a":{"b":1}},{"a":2}]"#,
        "",
        INDEX_NUM_B,
        5,
    ),
    (
        "map(.a) | map(.b) | first",
        r#"[{"a":{"b":1}},{"a":2}]"#,
        "",
        INDEX_NUM_B,
        5,
    ),
    (
        "map(.a) | map(select(.b == 1)) | first",
        r#"[{"a":{"b":1}},{"a":2}]"#,
        "",
        INDEX_NUM_B,
        5,
    ),
    // Non-inert RHS / effects / arithmetic / control flow inside `select` (must still drain)
    (
        "map(select(.k == (1 | debug))) | first",
        r#"[{"k":1},{"k":2}]"#,
        "{\"k\":1}\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",1]\n",
        0,
    ),
    (
        "map(stderr | select(.k == 1)) | first",
        r#"[{"k":1},{"k":2}]"#,
        "{\"k\":1}\n",
        "{\"k\":1}{\"k\":2}",
        0,
    ),
    (
        "map(select(.k + 1 == 2)) | first",
        r#"[{"k":1},{"k":"x"}]"#,
        "",
        ADD_ERR,
        5,
    ),
    (
        "[label $l | map(if .k == 2 then break $l else . end) | first]",
        r#"[{"k":1},{"k":2}]"#,
        "[]\n",
        "",
        0,
    ),
    (
        "map(if .k == 2 then halt else . end) | first",
        r#"[{"k":1},{"k":2}]"#,
        "",
        "",
        0,
    ),
    // Widened `expr_is_inert` total ops on mixed types
    (
        "map(type) | first",
        r#"[1,"x",null,true,[],{}]"#,
        "\"number\"\n",
        "",
        0,
    ),
    (
        r#"map(type == "number") | first"#,
        r#"[1,"x",null]"#,
        "true\n",
        "",
        0,
    ),
    (
        "map(. < 2) | first",
        r#"[1,"x",null,[],{}]"#,
        "true\n",
        "",
        0,
    ),
    (
        r#"map(select(. == 1 or . == "x")) | first"#,
        r#"[1,"x",null]"#,
        "1\n",
        "",
        0,
    ),
    (
        "map(. and true) | first",
        r#"[1,"x",null]"#,
        "true\n",
        "",
        0,
    ),
    ("map(not) | first", r#"[1,"x",null]"#, "false\n", "", 0),
    // Call machine (`def`) route with object-or-null, mixed arrays, and `sort_by`
    (
        "def id: .; map(select(.k == 1)) | first | id",
        r#"[{"k":1},{"k":2}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "def id: .; map(select(.k == 1)) | first | id",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "def id: .; sort_by(.k) | map(select(.k == 1)) | first | id",
        r#"[{"k":2},{"k":1}]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
    (
        "def id: .; sort_by(.k) | map(select(.k == 1)) | first | id",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    // `def` shadowing builtins must never be treated as inert
    (
        r#"def type: error("shadowed"); map(type) | first"#,
        "[1,2]",
        "",
        "jq: error (at <stdin>:0): shadowed\n",
        5,
    ),
    (
        "def select(f): debug | if f then . else empty end; map(select(.k == 1)) | first",
        r#"[{"k":1},{"k":2}]"#,
        "{\"k\":1}\n",
        "[\"DEBUG:\",{\"k\":1}]\n[\"DEBUG:\",{\"k\":2}]\n",
        0,
    ),
    // Object input (`LazySource::Values`) must drain and raise on non-object values
    (
        "map(.k) | first",
        r#"{"a":{"k":1},"b":2}"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    // #7565 fusion with widened `expr_is_inert`
    (
        r#"map(debug("f")) | map(select(. == 1))"#,
        "[1,2,3]",
        "[1]\n",
        "[\"DEBUG:\",\"f\"]\n[\"DEBUG:\",\"f\"]\n[\"DEBUG:\",\"f\"]\n",
        0,
    ),
    (
        r#"map(select(. == 1)) | map(debug("g"))"#,
        "[1,2,3]",
        "[1]\n",
        "[\"DEBUG:\",\"g\"]\n",
        0,
    ),
    (
        r#"map(debug("f")) | map(type)"#,
        r#"[1,"x",null]"#,
        "[\"number\",\"string\",\"null\"]\n",
        "[\"DEBUG:\",\"f\"]\n[\"DEBUG:\",\"f\"]\n[\"DEBUG:\",\"f\"]\n",
        0,
    ),
    (
        r#"map(debug("f")) | map(. < 2)"#,
        r#"[1,"x",null]"#,
        "[true,false,true]\n",
        "[\"DEBUG:\",\"f\"]\n[\"DEBUG:\",\"f\"]\n[\"DEBUG:\",\"f\"]\n",
        0,
    ),
    // #4800 `path(foreach ...)` with widened `expr_is_inert`
    (
        r#"path(. as $x | foreach . as $i (.; foreach (try ($x as {a:$a} | .)) as $y (.; type; .) | . == "object"; empty))"#,
        r#"{"a":1}"#,
        "",
        "",
        0,
    ),
    (
        r#"path(. as $x | foreach . as $i (.; select(type == "object" and . == $x); empty))"#,
        r#"{"a":1}"#,
        "",
        "",
        0,
    ),
    // `try` / `?` around `map(select(.k == 1)) | first` and `.[0]?`
    (
        r#"try (map(select(.k == 1)) | first) catch "caught""#,
        r#"[{"k":1},2]"#,
        "\"caught\"\n",
        "",
        0,
    ),
    (
        "map(select(.k == 1)) | .[0]?",
        r#"[{"k":1},2]"#,
        "",
        INDEX_NUM_K,
        5,
    ),
    (
        "map(select(.k == 1)) | .[0]?",
        r#"[{"k":1},null]"#,
        "{\"k\":1}\n",
        "",
        0,
    ),
];

#[test]
fn early_stop_map_first_and_wider_inert_match_jq_8650() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (idx, (program, input, want_out, want_err, want_code)) in FIDELITY_ROWS.iter().enumerate() {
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

#[test]
fn non_inert_select_effects_and_input_still_drain_in_jq_order_8650() -> Result<()> {
    assert_eq!(
        run_jq_interleaved(
            &["-c", "map(select(.k == (1 | debug))) | first"],
            Some(r#"[{"k":1},{"k":2}]"#),
        )?,
        ("[\"DEBUG:\",1]\n[\"DEBUG:\",1]\n{\"k\":1}\n".to_string(), 0),
    );
    assert_eq!(
        run_jq_interleaved(
            &["-c", "map(stderr | select(.k == 1)) | first"],
            Some(r#"[{"k":1},{"k":2}]"#),
        )?,
        ("{\"k\":1}{\"k\":2}{\"k\":1}\n".to_string(), 0),
    );
    let (stdout, stderr, code) = run_jq_full(
        &["-c", "(map(select(.k == input)) | first), input"],
        Some("[{\"k\":1},{\"k\":2}]\n1\n2\n99\n"),
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("{\"k\":1}\n99\n", "", 0)
    );
    Ok(())
}
