//! #8724: `setpath` and `delpaths` follow an alias on a path whose integer step is written in the
//! filter, so a write into an aliased sequence reaches the anchor's node, as `.y[0] = 9` does.
//! Every row is a live yq v4.53.3 capture (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "x: &a [1, 2, 3]\ny: *a\n";
const MAP: &str = "x: &a {p: [1]}\ny: *a\n";
const MAPS: &str = "x: &a [{p: 1}]\ny: *a\n";

/// (document, filter, what both print).
const ROWS: &[(&str, &str, &str)] = &[
    (
        SEQ,
        r#"setpath(["y", 0]; 9)"#,
        r#"{"x":[9,2,3],"y":[9,2,3]}"#,
    ),
    (
        SEQ,
        r#"setpath(["y", -1]; 9)"#,
        r#"{"x":[1,2,9],"y":[1,2,9]}"#,
    ),
    (
        SEQ,
        r#"setpath(["y", 3]; 9)"#,
        r#"{"x":[1,2,3,9],"y":[1,2,3,9]}"#,
    ),
    (
        SEQ,
        r#"setpath(["y", 0x1]; 9)"#,
        r#"{"x":[1,9,3],"y":[1,9,3]}"#,
    ),
    (
        SEQ,
        r#".i = 1 | setpath(["y", .i]; 9)"#,
        r#"{"x":[1,9,3],"y":[1,9,3],"i":1}"#,
    ),
    (SEQ, r#"delpaths([["y", 0]])"#, r#"{"x":[2,3],"y":[2,3]}"#),
    (SEQ, r#"delpaths([["y", -1]])"#, r#"{"x":[1,2],"y":[1,2]}"#),
    (
        SEQ,
        r#"delpaths([["y", 0], ["x", 1]])"#,
        r#"{"x":[2],"y":[2]}"#,
    ),
    (
        MAP,
        r#"setpath(["y", "p", 0]; 9)"#,
        r#"{"x":{"p":[9]},"y":{"p":[9]}}"#,
    ),
    (
        MAP,
        r#"setpath(["y", 3]; 9)"#,
        r#"{"x":{"p":[1],"3":9},"y":{"p":[1],"3":9}}"#,
    ),
    (
        MAPS,
        r#"setpath(["y", 0, "p"]; 9)"#,
        r#"{"x":[{"p":9}],"y":[{"p":9}]}"#,
    ),
    (MAPS, r#"delpaths([["y", 0]])"#, r#"{"x":[],"y":[]}"#),
    (SEQ, r#"delpaths([["y"], ["y", 0]])"#, r#"{"x":[1,2,3]}"#),
    (SEQ, r#"delpaths([["x"], ["y", 0]])"#, r#"{"y":[2,3]}"#),
    (
        "x: &a {p: 1, q: 1}\ns: [*a, {p: 2, q: 2}]\n",
        r#"delpaths([["s", 0], ["s", 0, "p"]])"#,
        r#"{"x":{"p":1,"q":1},"s":[{"q":2}]}"#,
    ),
];

#[test]
fn an_integer_step_through_an_alias_writes_the_anchor() -> Result<()> {
    for &(doc, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

#[test]
fn yaml_output_keeps_the_anchor_and_alias() -> Result<()> {
    let (out, code) = run_yq_stdin(r#"setpath(["y", 0]; 9)"#, SEQ, &[])?;
    assert_eq!((out.as_str(), code), ("x: &a [9, 2, 3]\ny: *a\n", 0));
    Ok(())
}
