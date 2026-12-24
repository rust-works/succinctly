//! #9645: a write that selects by `line` or `column` where an earlier stage added nodes beside others,
//! wrote through `..`, or stands in the same `|=`, `with` or binding. The nodes whose position is not
//! known read as line `0`, so `select(line < 4)` took them too.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 2, 3, 5 and 7, `b`'s on 9 and 10, `m`'s members on 12 and 14, and `n` is
/// on 15.
const DOC: &str = "a:\n  - 3\n  - 1\n\n  - 2\n\n  - 2\nb:\n  - x: 2\n  - x: 1\nm:\n  p: 1\n  q:\n    r: 2\nn: 0\nd: [[5],\n  [6]]\n";
const REFUSED: &str = "cannot select what to write by line or column here";

fn refused(filters: &[&str]) -> Result<()> {
    for filter in filters {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!((code, out.as_str()), (1, ""), "{filter}: {err}");
        assert!(err.contains(REFUSED), "{filter}: {err}");
    }
    Ok(())
}

/// yq v4.53.3 keeps a node in each that was deleted or written over here.
#[test]
#[rustfmt::skip]
fn a_write_does_not_take_added_nodes_9645() -> Result<()> {
    refused(&[
        ".a += .b | del(.a[] | select(line < 4))", ".a += .n | del(.a[] | select(line <= 3))",
        ".a += [.n] | (.a[] | select(line < 4)) = 9", ".a += .b | del(.a[] | select(line != 3))",
        ".a += .b | del(.a[] | select(3 > line))", ".a += .b | del(.a[] | select((line) < (4)))",
        ".a += .b | del(.a[] | select(column < 3))", ".a += .b | del(.a[] | select(line < 3 or . == 1))",
        ".a *= .b | del(.a[] | select(line < 4))", ".a *=+ .b | del(.a[] | select(line < 4))",
        ".a |= . *+ [.[0]] | del(.a[] | select(line < 2))", ".m | . * .q * {\"s\": [.p]} | del(.s[] | select(line < 3))",
        ".m += .m.q | del(.m[] | select(line < 13))", ".m *= .m.q | del(.m.q.r | select(line < 9))", ".m *= {\"q\": .b} | del(.m.q[] | select(line < 4))",
        ". += {\"k\": .m} | del(.[] | select(line < 3))", ". += {\"k\": {\"j\": .m}} | del(.k[] | select(line < 3))",
        ". += {(.n | tostring): .m} | del(.[] | select(line < 3))", ".b as $x | .a += $x | del(.a[] | select(line < 4))",
    ])
}

/// yq v4.53.3 keeps a node in each that was deleted or written over here.
#[test]
#[rustfmt::skip]
fn a_write_does_not_take_unknown_nodes_through_a_descent_9645() -> Result<()> {
    refused(&[
        ".n = .b | (.n | .. | select(line < 9)) = 0",
        "(.. | select(tag == \"!!seq\")) |= sort | del(.d[] | select(line < 3))",
        "(.. | select(tag == \"!!seq\")) |= . + [9] | del(.a[] | select(line < 3))",
        "(.. | select(tag == \"!!seq\")) += [.n] | del(.a[] | select(line < 3))",
        "(.. | select(tag == \"!!seq\")) -= [1] | del(.a[] | select(line < 3))",
        ".m.p as $i | .a[$i:] | del(.[] | select(line < 4))",
    ])
}

/// yq v4.53.3 keeps a node in each that was deleted or written over here.
#[test]
#[rustfmt::skip]
fn a_nested_write_does_not_select_by_unknown_positions_9645() -> Result<()> {
    refused(&[
        ".a |= (reverse | del(.[] | select(line < 3)))", ".a |= reverse | .a |= del(.[] | select(line < 3))",
        ".a |= (.[0] = 9 | reverse | del(.[] | select(line < 5)))",
        ".m |= (.p = 5 | .q |= (to_entries | del(.[].value | select(line < 3))))",
        "with(.a; . |= reverse | del(.[] | select(line < 3)))", "with(.; .a |= sort | (.a[] | select(line < 3)) = 0)",
        ". as $x | .a |= reverse | del(.a[] | select(line < 3))", ".a |= reverse | . as $x | del(.a[] | select(line < 3))",
        ".a |= (. as $x | sort | del(.[] | select(line < 3)))", ".b as $x | .new = $x | del(.new[] | select(line < 4))",
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_write_that_cannot_take_unknown_nodes_still_runs_9645() -> Result<()> {
    for (filter, want) in [
        // No node on line 0 is selected, and those that were there are where they were.
        (".a += .b | del(.a[] | select(line == 3)) | .a", r#"[3,2,2,{"x":2},{"x":1}]"#),
        (".a += .b | del(.a[] | select(line > 1 and line < 4)) | .a", r#"[2,2,{"x":2},{"x":1}]"#),
        (".a += .b | (.a[] | select(line == 3 or line == 5)) = 9 | .a", r#"[3,9,9,2,{"x":2},{"x":1}]"#),
        (".a += .b | del(.a[] | select(line > 9 and . == 2)) | .a", r#"[3,1,2,2,{"x":2},{"x":1}]"#),
        // Other nodes than those added.
        (".a += .b | del(.m[] | select(line < 13)) | .m", r#"{"q":{"r":2}}"#),
        (r#". += {"k": .m} | del(.b[] | select(line < 10)) | .b"#, r#"[{"x":1}]"#),
        // yq puts a member that a merge adds on line 0 too.
        (r#". *= {"k": .m} | del(.k | select(line == 0)) | has("k")"#, "false"),
        // So a member of a merged mapping is refused only from the step below it on.
        (".m *= .m.q | del(.m.p | select(line < 12)) | .m", r#"{"p":1,"q":{"r":2},"r":2}"#),
        (".m *= .m.q | del(.m.p | select(line < 13)) | .m", r#"{"q":{"r":2},"r":2}"#),
        (".m *= .m.q | del(.m.r | select(line < 12)) | .m", r#"{"p":1,"q":{"r":2}}"#),
        // The literal may stand first.
        (".a += .b | del(.a[] | select(3 == line)) | .a", r#"[3,2,2,{"x":2},{"x":1}]"#),
        (".a += .b | (.a[] | select(4 < line and 6 > line)) = 9 | .a", r#"[3,1,9,2,{"x":2},{"x":1}]"#),
        (".a += .b | del(.a[] | select(2 <= line and 3 >= line)) | .a", r#"[2,2,{"x":2},{"x":1}]"#),
        // The write does not run.
        (".zz[] |= (reverse | del(.[] | select(line < 3))) | .zz", "[]"),
        (".a[] |= (select(false) | reverse | del(.[] | select(line < 3))) | .a", "[3,1,2,2]"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!((code, out.trim_end()), (0, want), "{filter}: {err}");
    }
    Ok(())
}
