//! #8587: when a binding in scope holds a document node (`.a as $x`), `transpose_of_document`
//! either transposes the binding's shared `OwnedValue` directly by reference (`transpose_owned`,
//! for eager binds and already-filled deferred binds) or streams straight into columns (for a
//! pending deferred bind that has not materialized `.a` yet), instead of round-tripping through
//! the re-index bridge.
//!
//! Every row pins:
//! - COW preservation of `$x` (reading and mutating the transposed result leaves `$x` intact),
//! - `#2889`/`#3179` container identity (fresh outer/column arrays refuse `path($x)` and
//!   `path($row)`, while nested bound cells keep `path($y)` / `($y.k) = 9` / `del($y.k)`),
//! - bound objects, duplicate keys, empty containers, `NumberLiteral` spellings, eager binds
//!   (`(1 | $x)`), and already-filled deferred binds (`($x == .b), (.a | transpose)`),
//! - exact error parity (non-array rows, bound scalars, malformed input, and uncatchable
//!   `transpose: maximum output size exceeded` under `try` and `?`).
//!
//! Every expected jq answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c`.

use anyhow::Result;

use crate::run_jq_full;

/// A recursive `def` that routes the program to the call machine without running.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(program, input, stdout, stderr fragment, exit status)`.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    // Nested objects and arrays: `$x` stays intact across transpose and mutations of the result,
    // both with deferred (`$x`) and eager (`(1 | $x)`) bindings.
    (
        ".a as $x | (.a | transpose), $x",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"[[{"k":1},{"k":3}],[{"k":2},{"k":4}]]"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n"
        ),
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), (1 | $x)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"[[{"k":1},{"k":3}],[{"k":2},{"k":4}]]"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n"
        ),
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose | .[0][0].k = 99), $x",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"[[{"k":99},{"k":3}],[{"k":2},{"k":4}]]"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n"
        ),
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose | .[0][0].k = 99), (1 | $x)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"[[{"k":99},{"k":3}],[{"k":2},{"k":4}]]"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n"
        ),
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose | .[0][0] = 99), (1 | $x)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"[[99,{"k":3}],[{"k":2},{"k":4}]]"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n"
        ),
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose | .[0] = 99), (1 | $x)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"[99,[{"k":2},{"k":4}]]"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n"
        ),
        "",
        0,
    ),
    // #2889/#3179 identity: outer and column arrays are fresh (`path($x)` and `path($row)`
    // refuse), while cells inside the transposed columns keep the exact `Rc` identity of any
    // bound nested node (`path($y)` answers `[]`, `($y.k) = 9` and `del($y.k)` write through
    // without mutating `$x` or `$y`).
    (
        ".a as $x | (.a | transpose) | path($x)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "",
        "Invalid path expression",
        5,
    ),
    (
        ".a as $x | (.a | transpose) | .[0][0] | path($x[0][0])",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "",
        "Invalid path expression",
        5,
    ),
    (
        ".a as $x | (.a | transpose) | path($x)",
        r#"{"a":[]}"#,
        "",
        "Invalid path expression",
        5,
    ),
    (
        ".a[0] as $row | .a as $x | (.a | transpose) | .[0] | path($row)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "",
        "Invalid path expression",
        5,
    ),
    (
        ".a as $x | .a[0][0] as $y | (.a | transpose) | .[0][0] | path($y)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "[]\n",
        "",
        0,
    ),
    (
        ".a[0][0] as $y | .a as $x | (.a | transpose) | .[0][0] | path($y)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "[]\n",
        "",
        0,
    ),
    (
        ".a as $x | .a[0][0] as $y | ((.a | transpose) | .[0][0] | path($y)), ($x | length)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "[]\n2\n",
        "",
        0,
    ),
    (
        ".a as $x | ($x | length), (.a[0][0] as $y | (.a | transpose) | .[0][0] | path($y))",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "2\n[]\n",
        "",
        0,
    ),
    (
        ".a[0][0] as $y | .a as $x | ((.a | transpose) | .[0][0] | path($y)), ($x | length)",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "[]\n2\n",
        "",
        0,
    ),
    (
        ".a as $x | .a[0][0] as $y | (.a | transpose) | .[0][0] | ($y.k) = 9",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        "{\"k\":9}\n",
        "",
        0,
    ),
    (
        ".a[0][0] as $y | .a as $x | (.a | transpose | .[0][0] | ($y.k) = 9), $x, $y",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            r#"{"k":9}"#,
            "\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n",
            r#"{"k":1}"#,
            "\n"
        ),
        "",
        0,
    ),
    (
        ".a[0][0] as $y | .a as $x | (.a | transpose | .[0][0] | del($y.k)), $x, $y",
        r#"{"a":[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]}"#,
        concat!(
            "{}\n",
            r#"[[{"k":1},{"k":2}],[{"k":3},{"k":4}]]"#,
            "\n",
            r#"{"k":1}"#,
            "\n"
        ),
        "",
        0,
    ),
    // Bound objects, duplicate keys, empty containers, NumberLiteral spellings, and filled-lazy
    // deferred binds.
    (
        ".a as $x | (.a | transpose), (1 | $x)",
        r#"{"a":{"x":[1,2],"y":[3,4]}}"#,
        "[[1,3],[2,4]]\n{\"x\":[1,2],\"y\":[3,4]}\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), (1 | $x)",
        r#"{"a":{"x":[1,2],"x":[3,4],"y":[5,6]}}"#,
        "[[3,5],[4,6]]\n{\"x\":[3,4],\"y\":[5,6]}\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), $x",
        r#"{"a":{}}"#,
        "[]\n{}\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), $x",
        r#"{"a":[]}"#,
        "[]\n[]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), (1 | $x)",
        r#"{"a":[[1.000,1e1000],[100000000000000000001,-0]]}"#,
        concat!(
            "[[1.000,100000000000000000001],[1E+1000,-0]]\n",
            "[[1.000,1E+1000],[100000000000000000001,-0]]\n"
        ),
        "",
        0,
    ),
    (
        ".a as $x | ($x == .b), (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[1,2],[3,4]]}"#,
        "false\n[[1,3],[2,4]]\n2\n",
        "",
        0,
    ),
    // Errors on a bound node: bare, `try ... catch .`, and `transpose?`.
    (
        ".a as $x | (.a | transpose), (1 | $x)",
        r#"{"a":"abc"}"#,
        "",
        "Cannot iterate over string (\"abc\")",
        5,
    ),
    (
        ".a as $x | (.a | transpose), (1 | $x)",
        r#"{"a":1.000}"#,
        "",
        "Cannot iterate over number (1.000)",
        5,
    ),
    (
        ".a as $x | try (.a | transpose) catch ., (1 | $x)",
        r#"{"a":"abc"}"#,
        "\"Cannot iterate over string (\\\"abc\\\")\"\n\"abc\"\n",
        "",
        0,
    ),
    (
        ".a as $x | try (.a | transpose) catch ., (1 | $x)",
        r#"{"a":1.000}"#,
        "\"Cannot iterate over number (1.000)\"\n1.000\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose?), (1 | $x)",
        r#"{"a":"abc"}"#,
        "\"abc\"\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose?), (1 | $x)",
        r#"{"a":[[1,2],"ab"]}"#,
        "[[1,2],\"ab\"]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose?), (1 | $x)",
        r#"{"a":[true]}"#,
        "[true]\n",
        "",
        0,
    ),
    (
        ".a as $x | try (.a | transpose) catch ., (1 | $x)",
        r#"{"a":[[1,2],"ab"]}"#,
        "\"Cannot index string with number\"\n[[1,2],\"ab\"]\n",
        "",
        0,
    ),
    (
        ".a as $x | try (.a | transpose) catch ., (1 | $x)",
        r#"{"a":[true]}"#,
        "\"boolean (true) has no length\"\n[true]\n",
        "",
        0,
    ),
    (
        ".a as $x | try (.a | transpose) catch ., (1 | $x)",
        r#"{"a":[[1],{"a":1}]}"#,
        "\"Cannot index object with number\"\n[[1],{\"a\":1}]\n",
        "",
        0,
    ),
    (
        ".a as $x | try (.a | transpose) catch ., (1 | $x)",
        r#"{"a":[[1],42]}"#,
        "\"Cannot index number with number\"\n[[1],42]\n",
        "",
        0,
    ),
];

#[test]
fn transpose_of_a_bound_node_answers_as_jq_does_8587() -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    let path = dir.path().join("in.json");
    for &(program, input, stdout, fragment, code) in ROWS {
        std::fs::write(&path, input)?;
        let file = path.to_string_lossy().into_owned();
        let machine = format!("{DEF}{program}");
        for (args, stdin) in [
            (vec!["-c", program], Some(input)),
            (vec!["-c", program, file.as_str()], None),
            (vec!["-c", machine.as_str()], Some(input)),
            (vec!["-c", machine.as_str(), file.as_str()], None),
        ] {
            let (out, err, exit) = run_jq_full(&args, stdin)?;
            assert_eq!(
                (out.as_str(), exit),
                (stdout, code),
                "{args:?} over {input}: {err}"
            );
            assert!(err.contains(fragment), "{args:?} over {input}: {err}");
        }
    }
    Ok(())
}

#[test]
fn malformed_bound_node_raises_when_bound_8587() -> Result<()> {
    // Decode/delimiter errors inside `.a` are raised when `$x` is built (or when the plain read
    // declines to the validating walk), and remain uncatchable under `try` and `?`.
    let input = r#"{"a":[[1,2],[3,,4]]}"#;
    for program in [
        ".a as $x | (.a | transpose), ($x | length)",
        ".a as $x | (.a | transpose), (1 | $x | length)",
        ".a as $x | try (.a | transpose) catch \"caught\", (1 | $x | length)",
        ".a as $x | (.a | transpose?), (1 | $x | length)",
    ] {
        let (out, err, exit) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!((out.as_str(), exit), ("", 5), "{program}: {err}");
        assert!(
            err.contains("Expected value before ',' at line 1, column 16"),
            "{program}: {err}"
        );
    }
    Ok(())
}

#[test]
fn bound_node_transpose_cap_refusal_is_uncatchable_8587() -> Result<()> {
    // 1024-wide row plus 1024 empty rows -> 1024 * 1025 = 1_049_600 > TRANSPOSE_FREE_CELLS
    // (1_048_576) and > 16 * (1024 + 1025) = 32_784 (#3950). The resource-limit refusal must
    // match the bridge and escape both `try ... catch` and `?` on eager and deferred binds.
    let mut input = String::from(r#"{"a":[["#);
    for i in 0..1024 {
        if i > 0 {
            input.push(',');
        }
        input.push('0');
    }
    input.push(']');
    for _ in 0..1024 {
        input.push_str(",[]");
    }
    input.push_str("]}");

    for program in [
        ".a as $x | (.a | transpose), ($x | length)",
        ".a as $x | (.a | transpose), (1 | $x | length)",
        ".a as $x | try (.a | transpose) catch \"caught\", (1 | $x | length)",
        ".a as $x | (.a | transpose?), (1 | $x | length)",
        ".a as $x | try (.a | transpose) catch \"caught\", ($x | length)",
        ".a as $x | (.a | transpose?), ($x | length)",
    ] {
        let (out, err, exit) = run_jq_full(&["-c", program], Some(&input))?;
        assert_eq!((out.as_str(), exit), ("", 5), "{program}: {err}");
        assert!(
            err.contains("transpose: maximum output size exceeded"),
            "{program}: {err}"
        );
    }
    Ok(())
}
