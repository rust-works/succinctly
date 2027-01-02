//! #10264: `min` and `max` hand on the item they pick in its own slot, so yq writes through them
//! (`(.b | min) = 9`). Every expected value is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// (document, filter, what `yq -o=json -I=0` prints).
#[rustfmt::skip]
const JSON_ROWS: &[(&str, &str, &str)] = &[
    ("b: [3, 1, 2]\n", "(.b | min) = 9", "{\"b\":[3,9,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | max) = 9", "{\"b\":[9,1,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min) |= . + 5", "{\"b\":[3,6,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min) += 5", "{\"b\":[3,6,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | max) *= 5", "{\"b\":[15,1,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min) -= 1", "{\"b\":[3,0,2]}\n"),
    ("b: [3, 1, 2]\n", "with(.b | max; . = 9)", "{\"b\":[9,1,2]}\n"),
    ("b: [3, 1, 2]\n", "with(.b; (min) = 9)", "{\"b\":[3,9,2]}\n"),
    ("b: [3, 1, 2]\n", ".b |= ((min) = 9)", "{\"b\":[3,9,2]}\n"),
    ("b: [3, 1, 2]\n", ".b | (min) = 9", "[3,9,2]\n"),
    ("b: [3, 1, 2]\n", "(.b | (min, max)) = 9", "{\"b\":[9,9,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min) = (.b | max)", "{\"b\":[3,3,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min) = 9 | (.b | min) = 8", "{\"b\":[3,9,8]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min | select(. == 1)) = 9", "{\"b\":[3,9,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min | select(. == 2)) = 9", "{\"b\":[3,1,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | min, .c) = 5", "{\"b\":[3,5,2],\"c\":5}\n"),
    ("b: {x: 3, y: 1}\n", "(.b | min) = 9", "{\"b\":{\"x\":3,\"y\":9}}\n"),
    ("b: {x: 3, y: 1}\n", "(.b | max) += 9", "{\"b\":{\"x\":12,\"y\":1}}\n"),
    ("b: {x: 3, y: 1}\n", "with(.b | min; . = 9)", "{\"b\":{\"x\":3,\"y\":9}}\n"),
    ("[[3, 1], [2, 5]]\n", "(.[] | min) = 9", "[[3,9],[9,5]]\n"),
    ("[[3, 1], [2, 5]]\n", "map((max) += 1)", "[[4,1],[2,6]]\n"),
    ("[3, 1]\n", "with(min; . = 9)", "[3,9]\n"),
    ("b: [{c: 1}]\n", "(.b | min).c = 9", "{\"b\":[{\"c\":9}]}\n"),
    ("b: [~, 1]\n", "(.b | min) = 9", "{\"b\":[9,1]}\n"),
    ("b: [1, 1]\n", "(.b | max) = 9", "{\"b\":[9,1]}\n"),
    ("b: []\n", "(.b | min) = 9", "{\"b\":[]}\n"),
    ("b: {}\n", "(.b | max) |= 9", "{\"b\":{}}\n"),
    ("b: 5\n", "(.b | min) = 9", "{\"b\":5}\n"),
    ("b: ~\n", "(.b | min) = 9", "{\"b\":[]}\n"),
    ("b: ~\n", "(.b | min) |= 9", "{\"b\":[]}\n"),
    ("a: 1\n", "(.b | max) += 9", "{\"a\":1,\"b\":[]}\n"),
    ("a: 1\n", "(.b | min | .c) = 9", "{\"a\":1,\"b\":[]}\n"),
    ("b: [3, 1, 2]\n", "(.b | sort | min) = 9", "{\"b\":[3,1,2]}\n"),
    ("b: [3, 1, 2]\n", "([.b[]] | min) = 9", "{\"b\":[3,1,2]}\n"),
    ("b: [3, 1, 2]\n", "(.b | .[1:] | min) = 9", "{\"b\":[3,1,2]}\n"),
    ("b: [3, 1, 2]\n", ".b as $x | ($x | min) = 9", "{\"b\":[3,1,2]}\n"),
];

/// (document, filter, what `yq -o=json -I=0` prints): a `null` or missing container becomes `[]`, and
/// counts as no answer of its side of a `//`.
#[rustfmt::skip]
const CREATED_ROWS: &[(&str, &str, &str)] = &[
    ("a: 1\n", "(.c // (.b | min)) = 9", "{\"a\":1,\"c\":9,\"b\":[]}\n"),
    ("a: 1\n", "(.c // (.b | min)) |= 9", "{\"a\":1,\"c\":9,\"b\":[]}\n"),
    ("a: 1\n", "(.c // (.b | min)) += 9", "{\"a\":1,\"c\":9,\"b\":[]}\n"),
    ("a: 1\n", "with(.c // (.b | min); . = 9)", "{\"a\":1,\"c\":9,\"b\":[]}\n"),
    ("c: ~\n", "(.c // (.b | min)) = 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\n", "(.c // (.b | min)) |= 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\n", "(.c // (.b | min)) += 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\n", "with(.c // (.b | min); . = 9)", "{\"c\":9,\"b\":[]}\n"),
    ("c: false\n", "(.c // (.b | min)) = 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: false\n", "(.c // (.b | min)) |= 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: false\n", "with(.c // (.b | min); . = 9)", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: ~\n", "(.c // (.b | min)) = 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: ~\n", "(.c // (.b | min)) |= 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: ~\n", "(.c // (.b | min)) += 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: ~\n", "with(.c // (.b | min); . = 9)", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: []\n", "(.c // (.b | min)) = 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: []\n", "(.c // (.b | min)) |= 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: []\n", "(.c // (.b | min)) += 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: ~\nb: []\n", "with(.c // (.b | min); . = 9)", "{\"c\":9,\"b\":[]}\n"),
    ("c: 3\n", "(.c // (.b | min)) = 9", "{\"c\":9}\n"),
    ("c: 3\n", "(.c // (.b | min)) |= 9", "{\"c\":9}\n"),
    ("c: 3\n", "(.c // (.b | min)) += 9", "{\"c\":12}\n"),
    ("c: 3\n", "with(.c // (.b | min); . = 9)", "{\"c\":9}\n"),
    ("b: [3, 1]\n", "(.c // (.b | min)) = 9", "{\"b\":[3,9],\"c\":null}\n"),
    ("b: [3, 1]\n", "(.c // (.b | min)) |= 9", "{\"b\":[3,9],\"c\":null}\n"),
    ("b: [3, 1]\n", "(.c // (.b | min)) += 9", "{\"b\":[3,10],\"c\":null}\n"),
    ("b: [3, 1]\n", "with(.c // (.b | min); . = 9)", "{\"b\":[3,9],\"c\":null}\n"),
    ("a: 1\n", "((.b | min) // .c) = 9", "{\"a\":1,\"b\":[],\"c\":9}\n"),
    ("a: 1\n", "((.b | min) // .c) |= 9", "{\"a\":1,\"b\":[],\"c\":9}\n"),
    ("a: 1\n", "((.b | min) // (.d | max)) = 9", "{\"a\":1,\"b\":[],\"d\":[]}\n"),
    ("a: 1\n", "((.b | min) // (.d | max)) += 9", "{\"a\":1,\"b\":[],\"d\":[]}\n"),
    ("c: 3\n", "((.b | min) // .c) = 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: 3\n", "((.b | min) // .c) |= 9", "{\"c\":9,\"b\":[]}\n"),
    ("c: 3\n", "((.b | min) // (.d | max)) = 9", "{\"c\":3,\"b\":[],\"d\":[]}\n"),
    ("c: 3\n", "((.b | min) // (.d | max)) += 9", "{\"c\":3,\"b\":[],\"d\":[]}\n"),
    ("b: ~\n", "((.b | min) // .c) = 9", "{\"b\":[],\"c\":9}\n"),
    ("b: ~\n", "((.b | min) // .c) |= 9", "{\"b\":[],\"c\":9}\n"),
    ("b: ~\n", "((.b | min) // (.d | max)) = 9", "{\"b\":[],\"d\":[]}\n"),
    ("b: ~\n", "((.b | min) // (.d | max)) += 9", "{\"b\":[],\"d\":[]}\n"),
    ("a: 1\n", "(.b | .c // (min)) = 9", "{\"a\":1,\"b\":{\"c\":9}}\n"),
    ("b: ~\n", "(.b | min | select(. == 1)) = 9", "{\"b\":[]}\n"),
    ("b: ~\n", "(.b | min | select(. == 1)) |= 9", "{\"b\":[]}\n"),
    ("b: ~\n", "(.b | min | .[]) = 9", "{\"b\":[]}\n"),
    ("b: ~\n", "(.b | min | min) += 9", "{\"b\":[]}\n"),
    ("b: ~\n", "with(.b | min | .[]; . = 9)", "{\"b\":[]}\n"),
    ("b: ~\nc: [2, 1]\n", "(.[] | min) = 5", "{\"b\":[],\"c\":[2,5]}\n"),
    ("b: ~\nc: [2, 1]\n", "(.[] | min) |= . + 5", "{\"b\":[],\"c\":[2,6]}\n"),
    ("b: ~\nc: [2, 1]\n", "(.[] | min) += 5", "{\"b\":[],\"c\":[2,6]}\n"),
    ("~\n", "(min) = 9", "[]\n"),
    ("c: 1\n", "((.b | min), .c) = 9", "{\"c\":9,\"b\":[]}\n"),
];

/// (document, filter, what `yq` prints): comments, quotes and anchors stay where they were.
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    ("b:\n  - \"3\" # three\n  - \"1\" # one\n", "(.b | min) = \"x\"", "b:\n  - \"3\" # three\n  - \"x\" # one\n"),
    ("b:\n  x: 3 # three\n  y: 1 # one\n", "(.b | max) |= 9", "b:\n  x: 9 # three\n  y: 1 # one\n"),
    ("b: [3, 1, 2]\n", "(.b | min) style=\"double\"", "b: [3, \"1\", 2]\n"),
    ("x: &a [3, 1]\nb: *a\n", "(.b | min) = 9", "x: &a [3, 9]\nb: *a\n"),
    ("x: &a 1\nb: [*a]\n", "(.b | max) = 9", "x: &a 1\nb: [9]\n"),
];

/// (document, filter, yq's error). yq exits 1 and prints nothing.
#[rustfmt::skip]
const REFUSED: &[(&str, &str, &str)] = &[
    ("b: [a, 1]\n", "(.b | min) = 9", "!!int not yet supported for comparison"),
    ("b: [1, [1]]\n", "(.b | max) |= 9", "arrays not yet supported for comparison"),
    ("b: [true, false]\n", "(.b | min) += 9", "!!bool not yet supported for comparison"),
    ("x: &a 1\nb: [3, *a]\n", "(.b | min) = 9", " not yet supported for comparison"),
    ("[3, 1]\n", "min = 9", "'=' expects 2 args but there is 1"),
    ("[3, 1]\n", "max |= 9", "'|=' expects 2 args but there is 1"),
    ("[3, 1]\n", "min += 9", "'+=' expects 2 args but there is 1"),
    ("[3, 1]\n", "max *= 9", "'*=' expects 2 args but there is 1"),
    ("[3, 1]\n", "(min() = 9)", "'=' expects 2 args but there is 1"),
    ("[3, 1]\n", "min line_comment = \"x\"", "'line_comment' expects 2 args but there is 1"),
];

/// yq writes to `.b` itself for these, which hold no parentheses around `min`/`max`: refused here,
/// and never a write to the item.
const BARE_AFTER_A_PIPE: &[&str] = &[
    ".b | min = 9",
    ".b | max |= 9",
    ".b | min += 9",
    "with(.b; min = 9)",
    ".b | min style = \"double\"",
];

#[test]
fn a_write_through_min_or_max_reaches_the_item_10264() -> Result<()> {
    for (rows, args) in [
        (JSON_ROWS, &["-o=json", "-I=0"][..]),
        (CREATED_ROWS, &["-o=json", "-I=0"][..]),
        (YAML_ROWS, &[][..]),
    ] {
        for (document, filter, want) in rows {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, document, args)?;
            let got = (out.as_str(), err.as_str(), code);
            assert_eq!(got, (*want, "", 0), "{document:?} | {filter}");
        }
    }
    Ok(())
}

#[test]
fn a_write_through_min_or_max_refuses_what_yq_refuses_10264() -> Result<()> {
    for (document, filter, error) in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, document, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{document:?} | {filter}");
        assert!(err.contains(error), "{document:?} | {filter}: {err}");
    }
    Ok(())
}

#[test]
fn a_bare_min_or_max_target_after_a_pipe_is_refused_10264() -> Result<()> {
    for filter in BARE_AFTER_A_PIPE {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "b: [3, 1]\n", &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(
            err.contains("expects 2 args but there is 1"),
            "{filter}: {err}"
        );
    }
    Ok(())
}
