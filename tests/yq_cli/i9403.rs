//! #9403: a computed index over several nodes, followed by a read of the node, in the source of a
//! binding under `--eval-all`. The owned identity pipe cannot step it, and the process panicked.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "m: {a: {k: [a1, n], a1: 1}, b: {k: [a1, n], a1: 3}}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("((.m | parent | .[])[.k[0]] | di) as $x | $x", "0\n0\n"),
    ("((.m | parent | .[])[\"a\"] | [di, path]) as $x | $x", "[0,[\"m\",\"a\"]]\n"),
    ("((.m[] | parent | .[])[.m.a.k[0]] | path) as $x | $x", "[\"m\",\"a\",\"a1\"]\n[\"m\",\"b\",\"a1\"]\n[\"m\",\"a\",\"a1\"]\n[\"m\",\"b\",\"a1\"]\n"),
];

#[test]
fn a_computed_index_over_several_nodes_is_read_in_a_binding_9403() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}
