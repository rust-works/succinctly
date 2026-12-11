//! #8516: an assignment under an `as` binding copies its right side's style, comment, quoting and
//! alias as the same assignment without the binding does. Every row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\na: [0, {p: 1}]\nc: 3\n";

/// (filter, the last line or lines both print for `c`).
const ROWS: &[(&str, &str)] = &[
    (".k as $i | .c = .q", "c: \"s\" # qc\n"),
    (".k as $i | .c = .x", "c: [1] # xc\n"),
    (".k as $i | .c = .b", "c: *x\n"),
    (".k as $i | .c = .a[$i]", "c: {p: 1}\n"),
    (".q as $v | .c = $v", "c: \"s\" # qc\n"),
    (".x as $v | .c = $v", "c: [1] # xc\n"),
    (".q as $v | $v as $w | .c = $w", "c: \"s\" # qc\n"),
    (".nope as $v | .c = .q", "c: \"s\" # qc\n"),
    (".b as $v | .c = 5 | .b = $v", "c: 5\n"),
    (".nope as $v | .b = $v | .c = 5", "c: 5\n"),
    (
        ".k as $i | .c = .q | .d = .x",
        "c: \"s\" # qc\nd: [1] # xc\n",
    ),
];

#[test]
fn a_binding_keeps_what_the_assignment_copies() -> Result<()> {
    for &(filter, tail) in ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        let expected = format!("{}{tail}", DOC.strip_suffix("c: 3\n").unwrap_or(DOC));
        assert_eq!((out, code), (expected, 0), "{filter}");
    }
    Ok(())
}
