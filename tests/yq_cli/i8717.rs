//! #8717: a write through an alias reaches the anchor's node, and a later stage of the same program
//! reads what it left. Only a program that was a write from end to end had the alias handling here.
//! Every row is a live yq v4.53.3 capture (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "x: &a [1, 2, 3]\ny: *a\n";
const MAP: &str = "x: &a {p: 1, q: [2]}\ny: *a\n";

/// (document, filter, what both print).
const ROWS: &[(&str, &str, &str)] = &[
    (SEQ, r".y[0] = 9 | .x", r"[9,2,3]"),
    (SEQ, r"del(.y[0]) | .x", r"[2,3]"),
    (SEQ, r".y[0] |= . + 1 | .x", r"[2,2,3]"),
    (SEQ, r".y[0] = 9 | [.x, .y]", r"[[9,2,3],[9,2,3]]"),
    (SEQ, r".y[0] = 9 | .x[0]", r"9"),
    (SEQ, r#".y[0] = 9 | {"v": .x}"#, r#"{"v":[9,2,3]}"#),
    (SEQ, r".y[0] = 9 | .y[1] = 8 | .x", r"[9,8,3]"),
    (SEQ, r".y[0] = 9 | .x | length", r"3"),
    (SEQ, r#"setpath(["y", 0]; 9) | .x"#, r"[9,2,3]"),
    (MAP, r".y.p = 9 | .x.p", r"9"),
    (MAP, r"del(.y.p) | .x", r#"{"q":[2]}"#),
    (MAP, r".y.q[0] += 1 | .x.q", r"[3]"),
    (SEQ, r".y = 5 | .x", r"[1,2,3]"),
    (SEQ, r"del(.y) | .x", r"[1,2,3]"),
];

#[test]
fn a_later_stage_reads_what_a_write_through_an_alias_left_8717() -> Result<()> {
    for (document, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, document, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (*expected, 0),
            "{filter} over {document:?}"
        );
    }
    Ok(())
}
