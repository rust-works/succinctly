//! #9415: a second computed index over several nodes, in the source of a binding under `--eval-all`.
//! The parser binds the first node of the list around the source for it, and that binding was handed
//! whole to the owned identity pipe, which cannot run it: the process panicked.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const M: &str = "m: {k: p, l: {p: {q: 1}}}\nn: [1, 2]\n";
const O: &str = "a: {k: p, l: {p: {p: 1, k: 2}, q: {p: 3, k: 4}}}\nb: {k: q, l: {p: {p: 5, k: 6}, q: {p: 7, k: 8}}}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (M, "((.m | parent | .[])[key] | .l[][.k]) as $x | $x", ""),
    (M, "((.m | parent | .[])[key] | .l[.k]) as $x | $x", ""),
    (M, "((.m | parent | .[])[key] | .[][.k]) as $x | $x", "1\n"),
    (M, "((.m | parent | .[])[key] | .[][.k] | path) as $x | $x", "[\"m\",\"l\",\"p\",\"q\"]\n"),
    (M, "((.m | parent | .[])[.k] | .[.k] | di) as $x | $x", "0\n"),
    (O, "((.a | parent | .[])[\"l\"] | .[][(.p | \"p\")]) as $x | $x", "1\n3\n5\n7\n"),
    (O, "((.a | parent | .[])[\"l\"] | .[][(.p | \"p\")] | [di, path]) as $x | $x", "[0,[\"a\",\"l\",\"p\",\"p\"]]\n[0,[\"a\",\"l\",\"q\",\"p\"]]\n[0,[\"b\",\"l\",\"p\",\"p\"]]\n[0,[\"b\",\"l\",\"q\",\"p\"]]\n"),
];

#[test]
fn a_second_computed_index_is_read_in_a_binding_9415() -> Result<()> {
    for (doc, filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}
