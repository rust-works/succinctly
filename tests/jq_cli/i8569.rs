//! #8569: `transpose` of an owned value (`-n 'input | transpose | length'`, `inputs | transpose`,
//! `reduce . as $x (null; $x | transpose) | length`, pipe-computed arrays, `def` call pipes)
//! consumes uniquely owned rows in place (reusing column 0's buffer and moving cells directly out
//! of unique row blocks) without re-indexing or cell-by-cell cloning.
//!
//! Every expected jq answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c`.

use anyhow::Result;

use crate::run_jq_full;

/// `(extra_flags, program, input, stdout, stderr_fragment, exit_status)`.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i32,
);

const ROWS: &[Row] = &[
    // `input | transpose | ...` (null-input mode reads JSON documents as owned values).
    (
        &["-n"],
        "input | transpose | length",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | (transpose | length)",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | . | transpose | . | length",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | transpose",
        "[[1,2],[3,4]]",
        "[[1,3],[2,4]]\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | transpose | transpose",
        "[[1,2],[3,4]]",
        "[[1,2],[3,4]]\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | transpose | tostring",
        "[[1,2],[3,4]]",
        "\"[[1,3],[2,4]]\"\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | transpose | @json",
        "[[1,2],[3,4]]",
        "\"[[1,3],[2,4]]\"\n",
        "",
        0,
    ),
    // Single-column matrix (`width == 1`, reuses column 0 with zero extra column allocations).
    (
        &["-n"],
        "input | transpose",
        "[[10],[20],[30]]",
        "[[10,20,30]]\n",
        "",
        0,
    ),
    // Ragged rows with empty arrays and null rows.
    (
        &["-n"],
        "input | transpose",
        "[[],[1],[2,3,4],null]",
        "[[null,1,2,null],[null,null,3,null],[null,null,4,null]]\n",
        "",
        0,
    ),
    // Empty inputs (`[]`, `[[], null]`, `[0.0]`, `{}`) produce `[]`.
    (&["-n"], "input | transpose", "[]", "[]\n", "", 0),
    (&["-n"], "input | transpose", "[[],null]", "[]\n", "", 0),
    (&["-n"], "input | transpose", "[0.0]", "[]\n", "", 0),
    (&["-n"], "input | transpose", "{}", "[]\n", "", 0),
    // Object inputs transpose their values in key order.
    (
        &["-n"],
        "input | transpose",
        r#"{"a":[1,2],"b":[3]}"#,
        "[[1,3],[2,null]]\n",
        "",
        0,
    ),
    // NumberLiteral spellings survive move intact.
    (
        &["-n"],
        "input | transpose",
        "[[1.0,1e2],[2.50,-0.0]]",
        "[[1.0,2.50],[1E+2,-0.0]]\n",
        "",
        0,
    ),
    // Multiple documents via `inputs | transpose`.
    (
        &["-n"],
        "inputs | transpose",
        "[[1,2],[3,4]]\n[[5],[6,7]]\n",
        "[[1,3],[2,4]]\n[[5,6],[null,7]]\n",
        "",
        0,
    ),
    // `transpose?` and `try transpose catch .` over owned inputs.
    (&["-n"], "input | transpose?", "[1]", "", "", 0),
    (&["-n"], "input | transpose? | length", "[1]", "", "", 0),
    (
        &["-n"],
        "input | try transpose catch .",
        "[1]",
        "\"Cannot index number with number\"\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | try transpose catch .",
        "[[],true]",
        "\"boolean (true) has no length\"\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | try transpose catch .",
        "5",
        "\"Cannot iterate over number (5)\"\n",
        "",
        0,
    ),
    (
        &["-n"],
        "input | try transpose catch .",
        "null",
        "\"Cannot iterate over null (null)\"\n",
        "",
        0,
    ),
    // `reduce . as $x (null; $x | transpose)` and variants.
    (
        &[],
        "reduce . as $x (null; $x | transpose) | length",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose | length)",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose | transpose)",
        "[[1,2],[3,4]]",
        "[[1,2],[3,4]]\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose)",
        "[[1.0,1e2],[2.50,-0.0]]",
        "[[1.0,2.50],[1E+2,-0.0]]\n",
        "",
        0,
    ),
    (
        &[],
        "reduce .[] as $x (null; $x | transpose)",
        "[[[1,2],[3,4]],[[5,6],[7,8]]]",
        "[[5,7],[6,8]]\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose | .[])",
        "[[1,2],[3,4]]",
        "[2,4]\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose | empty)",
        "[[1,2],[3,4]]",
        "null\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose?)",
        "[1]",
        "null\n",
        "",
        0,
    ),
    (
        &[],
        "reduce . as $x (null; $x | transpose)",
        "[1]",
        "",
        "Cannot index number with number",
        5,
    ),
    // Multi-fork `reduce`: second INIT fork reads `null` as source, raising on `transpose`.
    (
        &[],
        "[reduce . as $x ((0, 1); try ($x | transpose) catch .)]",
        "[[1,2],[3,4]]",
        "[[[1,3],[2,4]],\"Cannot iterate over null (null)\"]\n",
        "",
        0,
    ),
    // Fold over accumulator directly (`try_eval_owned_step`).
    (
        &[],
        "reduce range(1) as $_ (.; transpose)",
        "[[1,2],[3,4]]",
        "[[1,3],[2,4]]\n",
        "",
        0,
    ),
    // Pipe-computed arrays, `map(.)`, `fromjson`, and `def` call pipes.
    (
        &["-n"],
        "[range(3) | [., . + 1]] | transpose | length",
        "",
        "2\n",
        "",
        0,
    ),
    (
        &["-n"],
        "[range(3) | [., . + 1]] | transpose",
        "",
        "[[0,1,2],[1,2,3]]\n",
        "",
        0,
    ),
    (
        &[],
        "map(.) | transpose | length",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    (
        &[],
        "fromjson | transpose | length",
        r#""[[1,2],[3,4]]""#,
        "2\n",
        "",
        0,
    ),
    (
        &[],
        "def f: .; f | transpose | length",
        "[[1,2],[3,4]]",
        "2\n",
        "",
        0,
    ),
    // Shared inner row stays intact under COW even when the outer array is unique and moved.
    (
        &["-n"],
        "[1,2] as $r | ([$r, [3,4]] | transpose | .[0][0] = 99), $r",
        "",
        "[[99,3],[2,4]]\n[1,2]\n",
        "",
        0,
    ),
    // `#2889` / `#3179` container identities survive owned `transpose` while outer/row identities
    // do not, and container NaN identity survives `reduce ... ($x | transpose)`.
    (
        &["-n"],
        "[[1]] as $x | ([[$x]] | transpose) | path(.[0][0] | $x)",
        "",
        "[0,0]\n",
        "",
        0,
    ),
    (
        &["-n"],
        "[[1]] as $x | ($x | transpose) | try path($x) catch .",
        "",
        "\"Invalid path expression with result [[1]]\"\n",
        "",
        0,
    ),
    (
        &["-n"],
        "[[nan]] as $a | reduce [[$a]] as $x (null; $x | transpose) | .[0][0] == $a",
        "",
        "true\n",
        "",
        0,
    ),
    // Ragged expansion cap (`#3950`) stays uncatchable under `try` and `?` on owned routes.
    (
        &["-n"],
        "[[range(2000)], (range(2000) | [])] | try transpose catch \"caught\"",
        "",
        "",
        "transpose: maximum output size exceeded",
        5,
    ),
    (
        &["-n"],
        "[[range(2000)], (range(2000) | [])] | transpose?",
        "",
        "",
        "transpose: maximum output size exceeded",
        5,
    ),
    (
        &["-n"],
        "[[range(2000)], (range(2000) | [])] | reduce . as $x (null; $x | transpose?)",
        "",
        "",
        "transpose: maximum output size exceeded",
        5,
    ),
];

#[test]
fn owned_transpose_moves_rows_with_exact_jq_semantics_8569() -> Result<()> {
    for &(flags, program, input, want_out, want_err, want_code) in ROWS {
        let mut args = vec!["-c"];
        args.extend_from_slice(flags);
        args.push(program);
        let stdin = if input.is_empty() { None } else { Some(input) };
        let (stdout, stderr, code) = run_jq_full(&args, stdin)?;
        assert_eq!(
            code, want_code,
            "{flags:?} {program:?} on {input:?}: stderr={stderr:?}"
        );
        assert_eq!(
            stdout, want_out,
            "{flags:?} {program:?} on {input:?}: stderr={stderr:?}"
        );
        if want_err.is_empty() {
            assert!(
                stderr.is_empty(),
                "{flags:?} {program:?} on {input:?}: unexpected stderr {stderr:?}"
            );
        } else {
            assert!(
                stderr.contains(want_err),
                "{flags:?} {program:?} on {input:?}: expected stderr containing {want_err:?}, got {stderr:?}"
            );
        }
    }
    Ok(())
}
