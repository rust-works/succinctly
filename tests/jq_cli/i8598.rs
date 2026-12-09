//! #8598: optional key/index reads (`$x[1]?`, `$x.a?`) and literal slices (`$x[1:2]`, `$x[1:2]?`)
//! of a bound container are answered from the value's tree rather than serialized to JSON and
//! re-indexed on every read (quadratic on the call machine and on streaming/fold owned routes).
//!
//! Every expected row below was captured from `/usr/bin/jq` 1.7.1 (`-c`) and is checked both as
//! written (the shipped route) and with a recursive `def` in scope (the call machine).

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::run_jq_full;

/// A recursive `def` that routes the program to the call machine without running.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(program, input, expected_stdout, expected_code)`.
/// When `expected_code == 5`, `expected_stdout` is an expected substring of `stderr`.
const ROWS: &[(&str, &str, &str, i32)] = &[
    // --- Optional field / index ---
    (". as $x | [.[] | $x[1]?]", "[1,2,3]", "[2,2,2]\n", 0),
    (". as $x | [.[] | $x[1]?] | length", "[1,2,3]", "3\n", 0),
    (". as $x | $x[-1]?", "[1,2,3]", "3\n", 0),
    (". as $x | $x[99]?", "[1,2,3]", "null\n", 0),
    (". as $x | $x[-9223372036854775808]?", "[1,2,3]", "null\n", 0),
    (". as $x | $x[1.5]?", "[1,2,3]", "2\n", 0),
    (". as $x | $x[nan]?", "[1,2,3]", "null\n", 0),
    (". as $x | $x[infinite]?", "[1,2,3]", "null\n", 0),
    (". as $x | $x[1]?", "{\"a\":1}", "", 0),
    (". as $x | $x.a?", "{\"a\":1}", "1\n", 0),
    (". as $x | $x.b?", "{\"a\":1}", "null\n", 0),
    (". as $x | $x.a?", "[1,2]", "", 0),
    (". as $x | [.[] | $x.a?] | length", "[1,2,3]", "0\n", 0),
    (". as $x | $x[\"a\"]?", "{\"a\":1}", "1\n", 0),
    (". as $x | $x[\"a\"]?", "[1,2]", "", 0),
    (". as $x | ($x[1])?", "[1,2]", "2\n", 0),
    (". as $x | ($x[1])?", "{\"a\":1}", "", 0),
    (". as $x | $x[1]??", "[1,2]", "2\n", 0),
    (". as $x | $x[1]??", "{\"a\":1}", "", 0),
    (". as $x | ($x | (.[1])?)", "[1,2]", "2\n", 0),
    (". as $x | ($x | (.[1]?))", "[1,2]", "2\n", 0),
    (". as $x | $x[0][1]?", "[[10,20],[30,40]]", "20\n", 0),
    (". as $x | $x[0]?[1]?", "[[10,20],[30,40]]", "20\n", 0),
    (". as $x | $x.a.b?", "{\"a\":{\"b\":7}}", "7\n", 0),
    (". as $x | $x.a.b?", "{\"a\":[1,2]}", "", 0),
    ("1 as $x | $x[1]?", "null", "", 0),
    ("1 as $x | $x.a?", "null", "", 0),
    ("null as $x | $x[1]?", "null", "null\n", 0),
    ("null as $x | $x.a?", "null", "null\n", 0),
    (". as $x | $x[1]?", "[1e30, 1.00]", "1.00\n", 0),
    // --- Literal slices (with and without `?`) ---
    (". as $x | [.[] | $x[1:2]]", "[1,2,3]", "[[2],[2],[2]]\n", 0),
    (". as $x | [.[] | $x[1:2]?]", "[1,2,3]", "[[2],[2],[2]]\n", 0),
    (". as $x | $x[:2]", "[1,2,3]", "[1,2]\n", 0),
    (". as $x | $x[1:]", "[1,2,3]", "[2,3]\n", 0),
    (". as $x | $x[-2:]", "[1,2,3]", "[2,3]\n", 0),
    (". as $x | $x[:-1]", "[1,2,3]", "[1,2]\n", 0),
    (". as $x | $x[2:1]", "[1,2,3]", "[]\n", 0),
    (". as $x | $x[1:2]", "[]", "[]\n", 0),
    (". as $x | ($x[1:2])?", "[1,2,3]", "[2]\n", 0),
    (". as $x | ($x[1:2])?", "{\"a\":1}", "", 0),
    (". as $x | $x[1:2]??", "{\"a\":1}", "", 0),
    (". as $x | $x[1:2][0]", "[1,2,3]", "2\n", 0),
    (". as $x | $x[1:2]?[0]?", "[1,2,3]", "2\n", 0),
    (
        ". as $x | $x[-9223372036854775808:]",
        "[1,2,3]",
        "[1,2,3]\n",
        0,
    ),
    (". as $x | $x[:-9223372036854775808]", "[1,2,3]", "[]\n", 0),
    (". as $x | $x[9223372036854775807:]", "[1,2,3]", "[]\n", 0),
    (
        ". as $x | $x[:9223372036854775807]",
        "[1,2,3]",
        "[1,2,3]\n",
        0,
    ),
    (". as $x | $x[-0.5:0.5]", "[0,1,2,3,4]", "[]\n", 0),
    (". as $x | $x[1.5:2.5]", "[0,1,2,3,4]", "[1,2]\n", 0),
    (". as $x | $x[-1.5:-0.5]", "[0,1,2,3,4]", "[3,4]\n", 0),
    (". as $x | $x[nan:2]", "[0,1,2,3,4]", "[0,1]\n", 0),
    (". as $x | $x[1:nan]", "[0,1,2,3,4]", "[1,2,3,4]\n", 0),
    (". as $x | $x[nan:2]?", "[0,1,2,3,4]", "[0,1]\n", 0),
    (
        ". as $x | $x[-infinite:infinite]",
        "[0,1,2,3,4]",
        "[0,1,2,3,4]\n",
        0,
    ),
    (". as $x | $x[infinite:2]", "[0,1,2,3,4]", "[]\n", 0),
    (". as $x | $x[1:-infinite]", "[0,1,2,3,4]", "[]\n", 0),
    // Strings (ASCII and multi-byte UTF-8)
    (". as $x | $x[1:3]", "\"abcdef\"", "\"bc\"\n", 0),
    (". as $x | $x[1:3]?", "\"abcdef\"", "\"bc\"\n", 0),
    (". as $x | $x[1:3]", "\"éàü😀\"", "\"àü\"\n", 0),
    (". as $x | $x[1:3]?", "\"éàü😀\"", "\"àü\"\n", 0),
    (". as $x | $x[1.5:3.5]", "\"abcde\"", "\"bcd\"\n", 0),
    (". as $x | $x[-2.5:-0.5]", "\"abcde\"", "\"cde\"\n", 0),
    (". as $x | $x[nan:2]", "\"abcde\"", "\"ab\"\n", 0),
    (". as $x | $x[1:2]", "\"\"", "\"\"\n", 0),
    // Null and non-sliceable targets (error without `?`, empty with `?`)
    (". as $x | $x[1:2]", "null", "null\n", 0),
    (". as $x | $x[1:2]?", "null", "null\n", 0),
    (
        ". as $x | $x[1:2]",
        "{\"a\":1}",
        "Cannot index object with object",
        5,
    ),
    (". as $x | $x[1:2]?", "{\"a\":1}", "", 0),
    (
        ". as $x | $x[1:2]",
        "123",
        "Cannot index number with object",
        5,
    ),
    (". as $x | $x[1:2]?", "123", "", 0),
    (
        ". as $x | $x[1:2]",
        "true",
        "Cannot index boolean with object",
        5,
    ),
    (". as $x | $x[1:2]?", "true", "", 0),
    // NumberLiteral spelling preservation
    (". as $x | $x[0:2]", "[1e30, 1.00]", "[1E+30,1.00]\n", 0),
    (
        ". as $x | $x[0:1] | .[0] | tojson",
        "[1e30, 1.00]",
        "\"1E+30\"\n",
        0,
    ),
    // --- #2889 / #3179 / #3191 / #6659 identity, path, del, update, label/break ---
    (". as $x | $x[0:3] | path($x)", "[1,2,3]", "[]\n", 0),
    (
        ". as $x | $x[1:2] | path($x)",
        "[1,2,3]",
        "Invalid path expression",
        5,
    ),
    (". as $x | $x[0:2] | path(.[0])", "[1,2,3]", "[0]\n", 0),
    (". as $x | $x[1:2] | path(.[0])", "[1,2,3]", "[0]\n", 0),
    (
        ". as $x | .[1] as $y | $x[1:2] | path($y)",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "Invalid path expression",
        5,
    ),
    (
        ". as $x | .[1] as $y | $x[1:2] | .[0] | path($y)",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[]\n",
        0,
    ),
    (
        ". as $x | .[1] as $y | $x[1:2] | path(.[0] | $y)",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[0]\n",
        0,
    ),
    (
        ". as $x | $x[0:2] as $s | $x[0:2] | path($s)",
        "[1,2,3]",
        "[]\n",
        0,
    ),
    (
        ". as $x | $x[0:2] as $s | $x[1:2] | path($s)",
        "[1,2,3]",
        "Invalid path expression",
        5,
    ),
    (
        ". as $x | $x[0:3] as $s | $x | path($s)",
        "[1,2,3]",
        "[]\n",
        0,
    ),
    (
        ". as $x | $x[0:] | path($x)",
        "\"abc\"",
        "Invalid path expression",
        5,
    ),
    (
        ". as $x | $x[0:3] | path($x)",
        "\"abc\"",
        "Invalid path expression",
        5,
    ),
    (
        ". as $x | path($x[1:2])",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[{\"start\":1,\"end\":2}]\n",
        0,
    ),
    (
        ". as $x | path($x[1:2][0])",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[{\"start\":1,\"end\":2},0]\n",
        0,
    ),
    (
        ". as $x | path($x[1]?)",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[1]\n",
        0,
    ),
    (
        ". as $x | path($x[1:2]?)",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[{\"start\":1,\"end\":2}]\n",
        0,
    ),
    (". as $x | del($x[1:2])", "[1,2,3]", "[1,3]\n", 0),
    (". as $x | del($x[1]?)", "[1,2,3]", "[1,3]\n", 0),
    (". as $x | ($x[1:2]) |= [9]", "[1,2,3]", "[1,9,3]\n", 0),
    (
        ". as $x | . as $y | $x[0:3] | ($y[0] = 9)",
        "[1,2,3]",
        "[9,2,3]\n",
        0,
    ),
    (
        ". as $x | [label $out | foreach .[] as $v (0; . + 1; if . == 2 then break $out else $x[1:2] end)]",
        "[1,2,3]",
        "[[2]]\n",
        0,
    ),
    (
        ". as $x | [label $out | foreach .[] as $v (0; . + 1; if . == 2 then break $out else $x[1]? end)]",
        "[1,2,3]",
        "[2]\n",
        0,
    ),
    (
        "[1,nan,2] as $x | [$x[0:2] == $x[0:2], $x[1:2] == $x[1:], $x[0:3] == $x, $x[1]? == $x[1]?]",
        "null",
        "[true,false,true,false]\n",
        0,
    ),
];

#[test]
fn optional_and_slice_reads_of_bound_nodes_match_jq_8598() -> Result<()> {
    for (program, input, expected, expected_code) in ROWS {
        for prog in [(*program).to_string(), format!("{DEF}{program}")] {
            let (stdout, stderr, code) = run_jq_full(&["-c", &prog], Some(input))?;
            assert_eq!(code, *expected_code, "{prog} over {input}: {stderr}");
            if *expected_code == 5 {
                assert!(
                    stderr.contains(expected),
                    "{prog} over {input}: expected {expected:?} in stderr, got {stderr:?}"
                );
            } else {
                assert_eq!(stdout, *expected, "{prog} over {input}: {stderr}");
            }
        }
    }
    Ok(())
}

/// Optional reads and literal slices over a 5,000-element bound container run in linear time on the
/// call machine and on streaming/fold routes rather than quadratic serialize-and-reindex.
#[test]
fn bound_optional_and_slice_reads_are_linear_8598() -> Result<()> {
    let n = 5_000;
    let arr_input = format!(
        "[{}]",
        (0..n)
            .map(|i| format!("{{\"a\":{i}}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let obj_input = format!(
        "{{{}}}",
        (0..n)
            .map(|i| format!("\"k{i}\":{i}"))
            .collect::<Vec<_>>()
            .join(",")
    );

    let cases: &[(&str, &str, &str)] = &[
        (
            &arr_input,
            &format!("{DEF}. as $x | [.[] | $x[1]?] | length"),
            "5000\n",
        ),
        (
            &arr_input,
            &format!("{DEF}. as $x | [.[] | $x[1:2]] | length"),
            "5000\n",
        ),
        (
            &arr_input,
            &format!("{DEF}. as $x | [.[] | $x[1:2]?] | length"),
            "5000\n",
        ),
        (
            &arr_input,
            &format!("{DEF}. as $x | [.[] | $x.a?] | length"),
            "0\n",
        ),
        (
            &obj_input,
            &format!("{DEF}. as $x | [.[] | $x.k1?] | length"),
            "5000\n",
        ),
        (
            &obj_input,
            &format!("{DEF}. as $x | [.[] | $x[1:2]?] | length"),
            "0\n",
        ),
        (
            &arr_input,
            ". as $x | [range(5000) | $x[1]?] | length",
            "5000\n",
        ),
        (
            &arr_input,
            ". as $x | [range(5000) | $x[1:2]?] | length",
            "5000\n",
        ),
    ];

    for (input, program, expected) in cases {
        let started = Instant::now();
        let (stdout, stderr, code) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!(code, 0, "{program}: {stderr}");
        assert_eq!(stdout, *expected, "{program}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{program}: {:?}",
            started.elapsed()
        );
    }
    Ok(())
}
