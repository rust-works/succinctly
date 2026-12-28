//! Part of #4476: `del()` through `min` and `max`, which hand on the item they pick with its slot.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const A: &str = r#"{"a":[3,1,2],"b":5}"#;

#[test]
fn test_4476_del_min_max_deletes_the_picked_item() -> Result<()> {
    for (doc, filter, want) in [
        (A, "del(.a | min)", r#"{"a":[3,2],"b":5}"#),
        (A, "del(.a | max)", r#"{"a":[1,2],"b":5}"#),
        (A, "del(.a | (max))", r#"{"a":[1,2],"b":5}"#),
        (A, "del(.a | min | . + 1)", r#"{"a":[3,2],"b":5}"#),
        (A, "del(.a | min | parent)", r#"{"b":5}"#),
        (A, "del(.a | min | select(. == 1))", r#"{"a":[3,2],"b":5}"#),
        (A, "del(.a | max | select(. == 1))", A),
        (A, "del(.a | (min, max))", r#"{"a":[2],"b":5}"#),
        (A, "del(.a | (min, 1))", A),
        (A, "del(.a | (1, min))", r#"{"a":[3,2],"b":5}"#),
        (A, "del((.a | min), .b)", r#"{"a":[3,2]}"#),
        (A, "del(.b, (.a | max))", r#"{"a":[1,2]}"#),
        (A, "del(.a | ((min) + 1))", r#"{"a":[3,2],"b":5}"#),
        (A, "del(.a | ((max) == 3))", r#"{"a":[1,2],"b":5}"#),
        (A, "del((.a | min) // .b)", r#"{"a":[3,2],"b":5}"#),
        (A, "del(.a | (min) as $x | $x)", r#"{"a":[3,2],"b":5}"#),
        (A, "del(.a as $x | $x | min)", A),
        (A, "del(.a | sort | min)", A),
        (A, "del(.b, ([3, 1] | min))", r#"{"a":[3,1,2]}"#),
        (A, "del(.b | min)", A),
        (A, ".a |= del(min)", r#"{"a":[3,2],"b":5}"#),
        (A, ".a | del(max)", "[1,2]"),
        (A, "del(.a | min) | .b = 2", r#"{"a":[3,2],"b":2}"#),
        (
            r#"{"a":{"y":4,"z":0},"b":5}"#,
            "del(.a | min)",
            r#"{"a":{"y":4},"b":5}"#,
        ),
        (
            r#"{"a":{"y":4,"z":0},"b":5}"#,
            "del(.a | max | tostring)",
            r#"{"a":{"z":0},"b":5}"#,
        ),
        (
            r#"{"a":{"y":4,"z":0},"b":5}"#,
            "del(.a | min | parent)",
            r#"{"b":5}"#,
        ),
        (
            r#"{"a":{"y":4,"z":0},"b":5}"#,
            "del(.a | min | select(. == 1))",
            r#"{"a":{"y":4,"z":0},"b":5}"#,
        ),
        (
            r#"{"a":[],"b":5,"n":null}"#,
            "del(.a | min)",
            r#"{"a":[],"b":5,"n":null}"#,
        ),
        (
            r#"{"a":[],"b":5,"n":null}"#,
            "del((.a | min) // .b)",
            r#"{"a":[],"n":null}"#,
        ),
        (
            r#"{"a":[],"b":5,"n":null}"#,
            "del(.n | min)",
            r#"{"a":[],"b":5,"n":[]}"#,
        ),
        (
            r#"{"a":[],"b":5,"n":null}"#,
            "del(.miss | max)",
            r#"{"a":[],"b":5,"n":null}"#,
        ),
        (
            r#"{"a":[[3,1],[2,5]]}"#,
            "del(.a[] | max)",
            r#"{"a":[[1],[2]]}"#,
        ),
        (
            r#"{"a":[[3,1],[2,5]]}"#,
            "del(.a | map(max) | .[0])",
            r#"{"a":[[3,1],[2,5]]}"#,
        ),
        (
            r#"{"a":[[3,1],[2,5]]}"#,
            ".a[] |= del(max)",
            r#"{"a":[[1],[2]]}"#,
        ),
        (
            r#"{"a":[{"k":1,"l":2}]}"#,
            "del(.a | max | .k)",
            r#"{"a":[{"l":2}]}"#,
        ),
        (
            r#"{"a":[{"k":1,"l":2}]}"#,
            "del(.a | min | max)",
            r#"{"a":[{"k":1}]}"#,
        ),
        (r#"{"a":[null,2]}"#, "del(.a | min)", r#"{"a":[2]}"#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (want, "", 0), "{filter} over {doc}");
    }
    Ok(())
}

/// yq refuses the first three as well. It reads an unparenthesised `min` beside an operator another
/// way (`.a | (min == 1)` answers nothing) and keeps the document there, so nothing may be deleted.
#[test]
fn test_4476_del_min_max_refusals() -> Result<()> {
    let refused = "Invalid path expression";
    for (doc, filter, needle) in [
        (
            "a: [1, x]",
            "del(.a | min)",
            "!!str not yet supported for comparison",
        ),
        (
            "a: [[1], [2]]",
            "del(.a | max)",
            "arrays not yet supported for comparison",
        ),
        ("x: &x 1\na: [*x, 2]", "del(.a | min)", refused),
        (A, "del(.a | (min == 1))", refused),
        (A, "del(.a | (min + 1))", refused),
        (A, "del(.a | (.[0] + min))", refused),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter} over {doc}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    Ok(())
}

/// Comments stay with their items, and an alias or a merge key reaches the anchor's node.
#[test]
fn test_4476_del_min_max_keeps_the_yaml_presentation() -> Result<()> {
    for (doc, filter, want) in [
        (
            "# h\na:\n  # one\n  - 3 # c3\n  # two\n  - 1 # c1\n  # three\n  - 2 # c2\nb: 1\n",
            "del(.a | min)",
            "# h\na:\n  # one\n  - 3 # c3\n  # three\n  - 2 # c2\nb: 1\n",
        ),
        (
            "# h\na:\n  # one\n  - 3 # c3\n  # two\n  - 1 # c1\n  # three\n  - 2 # c2\nb: 1\n",
            "del(.a | max)",
            "# h\na:\n  # two\n  - 1 # c1\n  # three\n  - 2 # c2\nb: 1\n",
        ),
        (
            "- 3 # c\n- 1 # d\n- 2 # e\n",
            "del(min)",
            "- 3 # c\n- 2 # e\n",
        ),
        (
            "- 3 # c\n- 1 # d\n- 2 # e\n",
            "del(. | max)",
            "- 1 # d\n- 2 # e\n",
        ),
        // An alias elsewhere, or the one the navigation goes through, leaves the comments in place.
        (
            "x: &x 1\na:\n  - 3 # three\n  - 1 # one\n  - 2 # two\nb: *x\n",
            "del(.a | min)",
            "x: &x 1\na:\n  - 3 # three\n  - 2 # two\nb: *x\n",
        ),
        (
            "x: &x\n  - 3 # three\n  - 1 # one\n  - 2 # two\nb: *x\n",
            "del(.b | min)",
            "x: &x\n  - 3 # three\n  - 2 # two\nb: *x\n",
        ),
        (
            "a: 1\nb: 0\n---\na: 3\nb: 7\n",
            "del(min)",
            "a: 1\n---\nb: 7\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na: [*x]\n",
            "del(.a | min)",
            "x: &x {p: 1, q: 2}\na: []\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na: [*x]\n",
            "del(.a | min | .p)",
            "x: &x {q: 2}\na: [*x]\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na: [*x]\n",
            "del(.a | min | max)",
            "x: &x {p: 1}\na: [*x]\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na: [*x]\n",
            "del(.a | map(.) | min | .p)",
            "x: &x {q: 2}\na: [*x]\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na: *x\n",
            "del(.a | min)",
            "x: &x {q: 2}\na: *x\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na: *x\n",
            "del(.a | max | . + 1)",
            "x: &x {p: 1}\na: *x\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na:\n  <<: *x\n  r: 3\n",
            "del(.a | min)",
            "x: &x {q: 2}\na:\n  !!merge <<: *x\n  r: 3\n",
        ),
        (
            "x: &x {p: 1, q: 2}\na:\n  <<: *x\n  r: 3\n",
            "del(.a | max)",
            "x: &x {p: 1, q: 2}\na:\n  !!merge <<: *x\n",
        ),
        (
            "k: &k 1\na:\n  *k : 5\n  z: 7\n",
            "del(.a | min)",
            "k: &k 1\na:\n  z: 7\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    }
    Ok(())
}
