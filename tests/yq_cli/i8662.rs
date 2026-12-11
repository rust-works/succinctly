//! #8662: with `--unwrapScalar` off (the default under `-o=json`), yq's `to_yaml` and `@yaml` write a
//! scalar node as it was written -- anchor, tag, quoting, block style and comments -- where the value alone
//! was written here. `tostring`, and a run that unwraps scalars, give the value. Every expected value is a
//! live yq v4.53.3 capture.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, filter, stdout under `-o=json -I=0`).
const WRAPPED: &[(&str, &str, &str)] = &[
    ("a: &x 1\nb: *x\n", ".a | to_yaml", "\"&x 1\\n\"\n"),
    (
        "a: &x \"q\" # c\n",
        ".a | @yaml",
        "\"&x \\\"q\\\" # c\\n\"\n",
    ),
    ("a: 'q'\n", ".a | to_yaml", "\"'q'\\n\"\n"),
    ("a: !!str 1\n", ".a | to_yaml", "\"!!str 1\\n\"\n"),
    ("a: !t &x v\n", ".a | to_yaml", "\"&x !t v\\n\"\n"),
    ("a: !!int \"1\"\n", ".a | @yaml", "\"!!int \\\"1\\\"\\n\"\n"),
    ("a: ~ # c\n", ".a | to_yaml", "\"~ # c\\n\"\n"),
    ("a: TRUE\n", ".a | to_yaml", "\"TRUE\\n\"\n"),
    (
        "a: |\n  t\n  u\nb: 2\n",
        ".a | to_yaml",
        "\"|\\n  t\\n  u\\n\"\n",
    ),
    (
        "a: &x >- # c\n  t\n  u\n",
        ".a | to_yaml",
        "\"&x >- # c\\n  t u\\n\"\n",
    ),
    ("a: |\n  t\n", ".a | to_yaml(4)", "\"|\\n    t\\n\"\n"),
    ("a: &x\n", ".a | to_yaml", "\"&x\\n\"\n"),
    ("a: !t\n", ".a | to_yaml", "\"!t\\n\"\n"),
    ("a:\n", ".a | to_yaml", "\"\\n\"\n"),
    ("&x 1 # c\n", ". | to_yaml", "\"&x 1 # c\\n\"\n"),
    (
        "- 0\n# h\n- x # c\n# f\n\n- 2\n",
        ".[1] | to_yaml",
        "\"# h\\nx # c\\n# f\\n\"\n",
    ),
    (
        "- 1\n# h\n- |\n  s\n",
        ".[1] | to_yaml",
        "\"# h\\n|\\n  s\\n\"\n",
    ),
    ("- &x \"q\"\n", ".[0] | @yaml", "\"&x \\\"q\\\"\\n\"\n"),
    ("a: &x \"q\" # c\n", ".a | tostring", "\"q\"\n"),
    ("a: &x 1\n", ".a | tostring", "\"1\"\n"),
    // A later document's head comment, and one behind a byte-order mark.
    (
        "x\n---\n# h\ny\n",
        ". | to_yaml",
        "\"x\\n\"\n\"# h\\ny\\n\"\n",
    ),
    ("\u{feff}# h\ny\n", ". | to_yaml", "\"# h\\ny\\n\"\n"),
    // A width past what a collection is indented by still writes the node.
    ("a: &x \"q\"\n", ".a | to_yaml(10)", "\"&x \\\"q\\\"\\n\"\n"),
    ("a: &x |\n  t\n", ".a | to_yaml(12)", "\"&x |\\n  t\\n\"\n"),
];

/// (document, filter, stdout under the default YAML output).
const UNWRAPPED: &[(&str, &str, &str)] = &[
    ("a: &x 1\n", ".a | to_yaml", "1\n\n"),
    ("a: &x \"q\" # c\n", ".a | @yaml", "q\n\n"),
    ("a: |\n  t\n", ".a | to_yaml", "t\n\n\n"),
];

#[test]
fn a_scalar_node_is_written_as_itself_8662() -> Result<()> {
    for (rows, args) in [(WRAPPED, &["-o=json", "-I=0"][..]), (UNWRAPPED, &[][..])] {
        for &(document, filter, expected) in rows {
            let (out, code) = run_yq_stdin(filter, document, args)?;
            assert_eq!(
                (out.as_str(), code),
                (expected, 0),
                "{filter} {args:?} over {document:?}"
            );
        }
    }
    Ok(())
}
