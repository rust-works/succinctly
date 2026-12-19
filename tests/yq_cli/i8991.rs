//! #8991: an untagged empty value inside a flow collection prints as `null`. yq v4.53.3 writes `''`
//! (`{a: , b: 1}` is `{a: '', b: 1}`), which reads back as a string, so the owner decided on
//! 2026-12-19 to keep the value's type (ADR-0018 rule 4(b)). A tagged empty value and an empty key
//! are written as yq writes them. The rows are `succinctly yq`'s own.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, output)`.
const ROWS: &[(&str, &str, &str)] = &[
    ("a: [1, y: ,]\n", ".", "a: [1, {y: null}]\n"),
    ("a: [1, y: ,]\n", ".a", "[1, {y: null}]\n"),
    ("a: [1, y: ,]\n", ".a[1] as $x | [$x]", "- {y: null}\n"),
    ("{a: , b: 1}\n", ".", "{a: null, b: 1}\n"),
    ("{a: , b: 1}\n", "tostring", "{a: null, b: 1}\n"),
    ("{a: , b: 1}\n", "to_yaml", "{a: null, b: 1}\n\n"),
    ("{a: , b: 1}\n", ".c = 2", "{a: null, b: 1, c: 2}\n"),
    ("a: {b: &anc, c: 1}\n", ".", "a: {b: &anc null, c: 1}\n"),
    ("a: {b: &anc, c: 1}\n", ".a", "{b: &anc null, c: 1}\n"),
    ("a: [y: ]\n", ".", "a: [{y: null}]\n"),
    ("a: {b: ,}\ny:\n", ".", "a: {b: null}\ny:\n"),
    ("- {k: }\n- [k: ]\n", ".", "- {k: null}\n- [{k: null}]\n"),
    ("{a: {b: {c: }}}\n", ".", "{a: {b: {c: null}}}\n"),
    (
        "a: {b: , # c\n  d: 1}\n",
        ".",
        "a: {b: null, d: 1, # c\n}\n",
    ),
    ("a: &a {b: }\nc: *a\n", ".", "a: &a {b: null}\nc: *a\n"),
    (
        "a: &a {b: }\nc: *a\n",
        "explode(.)",
        "a: {b: null}\nc:\n  b: null\n",
    ),
    ("a: {b: }\nz: ''\n", ".", "a: {b: null}\nz: ''\n"),
    (
        "a: [{b: }, {c: ''}, {d: \"\"}]\n",
        ".a",
        "[{b: null}, {c: ''}, {d: \"\"}]\n",
    ),
    (
        "a: {b: !!str , c: !Foo , d: !!null , e: 1}\n",
        ".",
        "a: {b: !!str '', c: !Foo '', d: !!null '', e: 1}\n",
    ),
    ("a: {? , z: 2}\n", ".", "a: {'': null, z: 2}\n"),
    ("a: {b: }\n", ".a.b | tag", "!!null\n"),
    (
        "a: {b: }\n",
        ". | to_yaml | from_yaml | .a.b | tag",
        "!!null\n",
    ),
];

#[test]
fn test_empty_flow_value_prints_null_8991() -> Result<()> {
    for (doc, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{doc:?} {filter}");
    }
    Ok(())
}
