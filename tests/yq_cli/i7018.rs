//! #7018: yq's `map(f)` keeps the mapped container's flow style and explicit tag (as `!!seq`) across
//! constructions, chained maps, bindings, commas, iteration, nested maps, and simple assignments,
//! without keeping the mapped container's inline comment or anchor.
//!
//! Every expected output is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `(filter, args, document, yq's output)`: flow style and `!!seq` tag across map shapes.
#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    ("[.a | map(.)]", &[], "a: [1, 2]\n", "- [1, 2]\n"),
    ("{\"x\": (.a | map(. == 1))}", &[], "a: [1, 2]\n", "x: [true, false]\n"),
    ("{\"x\": (.a | map(. == 1))} | to_yaml", &[], "a: [1, 2]\n", "x: [true, false]\n\n"),
    ("{\"x\": (.a | map(. == 1))} | tostring", &[], "a: [1, 2]\n", "x: [true, false]\n"),
    ("map(.) | map(. == 1)", &[], "[1, 2]\n", "[true, false]\n"),
    (". as $x | map(. == 1)", &[], "[1, 2]\n", "[true, false]\n"),
    ("map(. == 1), map(. == 2)", &[], "[1, 2]\n", "[true, false]\n[false, true]\n"),
    ("(.a | map(.)), (.b | map(.))", &[], "a: [1, 2]\nb: [3, 4]\n", "[1, 2]\n[3, 4]\n"),
    ("(.a | map(.)), (.b | map(.))", &[], "a: !!seq [1, 2]\nb: !!seq [3, 4]\n", "!!seq [1, 2]\n!!seq [3, 4]\n"),
    (".a | map(map(. == 1))", &[], "a:\n  - [1, 2]\n  - [3]\n", "- [true, false]\n- [false]\n"),
    (".a | map(.) | .", &[], "a: [1, 2]\n", "[1, 2]\n"),
    (".b[] | map(.)", &[], "b: [[1], [2]]\n", "[1]\n[2]\n"),
    (".c = (.a | map(.))", &[], "a: [1, 2]\n", "a: [1, 2]\nc: [1, 2]\n"),
    (".c = (.a | map(.))", &[], "a: [1, 2] # lc\n", "a: [1, 2] # lc\nc: [1, 2]\n"),
    (".c = (.a | map(.))", &[], "a: {x: 1, y: 2}\n", "a: {x: 1, y: 2}\nc: [1, 2]\n"),
    (".c = (.a | map(.))", &[], "a: {}\n", "a: {}\nc: {}\n"),
    (".c = (.a | map(.))", &[], "a: !!seq [1, 2]\n", "a: !!seq [1, 2]\nc: !!seq [1, 2]\n"),
    (".c = (.a | map(.))", &[], "a: !foo {x: 1}\n", "a: !foo {x: 1}\nc: !!seq [1]\n"),
    ("map_values(.)", &[], "!foo [1, 2] # lc\n", "!foo [1, 2] # lc\n"),
    ("map(select(. > 0))", &[], "&anc [1, 2] # lc\n", "[1, 2]\n"),
    ("[.a | map(.)]", &[], "a: {x: 1, y: 2}\n", "- [1, 2]\n"),
    ("[.a | map(. + \"s\")]", &[], "a: [\"a\", \"b\"]\n", "- [\"as\", \"bs\"]\n"),
    ("[.a | map(.)]", &[], "a: [1, # c\n  2]\n", "- [1, # c\n  2]\n"),
    ("[.a | map(.)]", &[], "a: []\n", "- []\n"),
    ("[.a | map(.)]", &[], "a: {}\n", "- {}\n"),
    (".a | map(.)", &[], "a: !!seq [1, 2]\n", "!!seq [1, 2]\n"),
    (".a | map(.)", &[], "a: !foo {x: 1}\n", "!!seq [1]\n"),
    (".a | map(.)", &[], "a: !!seq\n  - 1\n", "!!seq\n- 1\n"),
    (".a | map(.y)", &[], "a: !!seq [{x: 1}]\n", "!!seq [null]\n"),
    (".a | map(.y)", &[], "a: !!seq\n  - {x: 1}\n", "!!seq\n- null\n"),
    (".a | map(.) | map(. == 1)", &[], "a: !!seq [1, 2]\n", "!!seq [true, false]\n"),
    (".a | map(.) | map(. == 1)", &[], "a: !!seq\n  - 1\n", "!!seq\n- true\n"),
    (".a | map(select(. > 5))", &[], "a: !!seq\n  - 1\n", "!!seq []\n"),
    (".b | map(.)", &[], "a: &x !!seq [1, 2]\nb: *x\n", "- 1\n- 2\n"),
    ("[.b | map(.)]", &[], "a: &x [1, 2]\nb: *x\n", "- - 1\n  - 2\n"),
    (".a | map(.)", &["-P"], "a: [1, 2]\n", "- 1\n- 2\n"),
    (".a | map(.)", &["-P"], "a: !!seq [1, 2]\n", "- 1\n- 2\n"),
    ("{\"x\": (.a | map(. == 1))}", &["-P"], "a: [1, 2]\n", "x:\n  - true\n  - false\n"),
    (".a | map(.)", &["-o=json"], "a: [1, 2]\n", "[\n  1,\n  2\n]\n"),
];

/// DOM-route twins (`--arg` forces the DOM path where streaming would otherwise run).
#[rustfmt::skip]
const DOM_ROWS: &[(&str, &str, &str)] = &[
    ("[.a | map(.)]", "a: [1, 2]\n", "- [1, 2]\n"),
    ("{\"x\": (.a | map(. == 1))}", "a: [1, 2]\n", "x: [true, false]\n"),
    (".a | map(map(. == 1))", "a:\n  - [1, 2]\n  - [3]\n", "- [true, false]\n- [false]\n"),
    (".a | map(.)", "a: !!seq [1, 2]\n", "!!seq [1, 2]\n"),
    (".a | map(.)", "a: !foo {x: 1}\n", "!!seq [1]\n"),
    (".a | map(.)", "a: !!seq\n  - 1\n", "!!seq\n- 1\n"),
    (".a | map(.)", "a: !foo []\n", "!foo []\n"),
    (".a | map(.)", "a: [] # lc\n", "[] # lc\n"),
    (".a | map(.)", "a:\n  - 1\n  - 2\n", "- 1\n- 2\n"),
];

#[test]
fn map_keeps_flow_style_and_seq_tag_7018() -> Result<()> {
    for &(filter, args, doc, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} on {doc:?} with {args:?}"
        );
    }
    for &(filter, doc, expected) in DOM_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["--arg", "z", "1"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} on {doc:?} on DOM route"
        );
    }
    Ok(())
}
