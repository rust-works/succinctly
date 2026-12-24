//! #8199: a `..` left side behind a `[]` that iterates nothing creates what it walked, where it
//! raised `Cannot iterate over null`. Every expected output is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ZZ_EMPTY: &str = "b: 2\nzz: []\n";

/// `(input, filter, output)`.
const WRITES: &[(&str, &str, &str)] = &[
    ("b: 2\n", "(.zz[] | .. | select(. == 1)) = 5", ZZ_EMPTY),
    ("b: 2\n", "(.zz[] | ... | select(. == 1)) |= 5", ZZ_EMPTY),
    ("b: 2\n", "(.zz[] | .. | select(. == 1)) += 5", ZZ_EMPTY),
    (
        "b: 2\n",
        "(.zz[] | .. | select(. == 1)) |= error(\"x\")",
        ZZ_EMPTY,
    ),
    ("b: 2\n", "(.zz[] | .a | .. | select(. == 1)) = 5", ZZ_EMPTY),
    ("b: 2\n", "(.zz[][] | .. | select(. == 1)) = 5", ZZ_EMPTY),
    (
        "b: 2\n",
        "(.zz.a[] | .. | select(. == 1)) = 5",
        "b: 2\nzz:\n  a: []\n",
    ),
    (
        "b: 2\n",
        "(.zz[0][] | .. | select(. == 1)) = 5",
        "b: 2\nzz:\n  - []\n",
    ),
    (
        "a:\n  - b: null\n  - c: 1\n",
        "(.a[] | .b[] | .. | select(. == 1)) = 5",
        "a:\n  - b: []\n  - c: 1\n    b: []\n",
    ),
    (
        "a:\n  - c: 1\n",
        "(.a[0].b[] | .. | select(. == 1)) = 5",
        "a:\n  - c: 1\n    b: []\n",
    ),
    (
        "zz:\n  p:\n    c: 1\n",
        "(.zz[] | .b[] | .. | select(. == 1)) |= 5",
        "zz:\n  p:\n    c: 1\n    b: []\n",
    ),
    (
        "b: 2\n---\nb: 3\n",
        "(.zz[] | .. | select(. == 1)) = 5",
        "b: 2\nzz: []\n---\nb: 3\nzz: []\n",
    ),
    (
        "zz: [{}]\n",
        "(.zz[] | .a | .. | select(. == 1)) = 5",
        "zz: [{a: null}]\n",
    ),
    (
        "zz: [{}]\n",
        "(.zz[] | .a | .. | select(. == 1)) |= 5",
        "zz: [{a: null}]\n",
    ),
];

#[test]
fn a_descent_behind_an_empty_iteration_creates_what_it_walked_8199() -> Result<()> {
    for (input, filter, output) in WRITES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*output, "", 0),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// A right side that is not a literal is left to raise (yq prints `zz: []`), as is an iteration
/// that reaches a node or a scalar under one value and `null` under another (yq writes there).
#[test]
fn what_still_raises_behind_an_iteration_8199() -> Result<()> {
    for (input, filter) in [
        ("b: 2\n", "(.zz[] | .. | select(. == 1)) = .b"),
        (
            "a: [{b: null}, {b: [[1]]}]\n",
            "(.a[] | .b[] | .. | select(. == 1)) = 5",
        ),
        (
            "a: [{b: null}, {b: [[1]]}]\n",
            "(.a[] | .b[] | .. | select(. == 1)) |= 5",
        ),
        (
            "a: [{b: null}, {b: 2}]\n",
            "(.a[] | .b[] | .. | select(. == 1)) = 5",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: Cannot iterate over null (null)", 1),
            "{filter} {input:?}"
        );
    }
    Ok(())
}
