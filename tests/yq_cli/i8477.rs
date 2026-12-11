//! #8477: a `del` whose path iterates over positions that share a node deletes at that node once
//! per position, as yq does and as the explicit `del(.x[0], .y[0])` already did.
//! Every row is a live yq v4.53.3 capture (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

const PAIR: &str = "x: &a [1, 2]\ny: *a\n";
const THREE: &str = "x: &a [1, 2, 3]\ny: *a\nz: *a\n";
const MIXED: &str = "x: &a [1, 2]\ny: *a\nn: 5\nz: null\nm: {k: 1}\n";

/// (document, filter, what both print).
const ROWS: &[(&str, &str, &str)] = &[
    (PAIR, r"del(.[] | .[0])", r#"{"x":[],"y":[]}"#),
    (PAIR, r"del(.[][0])", r#"{"x":[],"y":[]}"#),
    (PAIR, r#"del(.[]["0"])"#, r#"{"x":[],"y":[]}"#),
    (THREE, r"del(.[] | .[0])", r#"{"x":[],"y":[],"z":[]}"#),
    (
        THREE,
        r"del(.[] | .[-1])",
        r#"{"x":[1,2],"y":[1,2],"z":[1,2]}"#,
    ),
    (
        MIXED,
        r"del(.[] | .[0])",
        r#"{"x":[],"y":[],"n":5,"z":[],"m":{"k":1}}"#,
    ),
    (
        "x: &a [[1, 2], [3, 4]]\ny: *a\n",
        r"del(.[][][0])",
        r#"{"x":[[],[]],"y":[[],[]]}"#,
    ),
    (
        "a: &a [1, 2, 3]\nb: [*a]\n",
        r"del(.b[][0])",
        r#"{"a":[2,3],"b":[[2,3]]}"#,
    ),
    // A key deleted twice is deleted once.
    (
        "x: &a {k: 1, j: 2}\ny: *a\n",
        r"del(.[] | .k)",
        r#"{"x":{"j":2},"y":{"j":2}}"#,
    ),
];

#[test]
fn each_position_of_a_shared_node_deletes_once() -> Result<()> {
    for &(doc, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

#[test]
fn yaml_output_keeps_the_alias() -> Result<()> {
    let (out, code) = run_yq_stdin(r"del(.[] | .[0])", PAIR, &[])?;
    assert_eq!((out.as_str(), code), ("x: &a []\ny: *a\n", 0));
    Ok(())
}
