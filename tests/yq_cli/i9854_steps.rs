//! #9854: a write after an earlier write read each `line` in its target as `0` where the target has
//! an index, a `[]?` or a key in brackets, goes on for more than a field after the `select`, or asks
//! for the line of a node below. `select(line == 0)` then took each node, with exit code 0.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 3, 4 and 5, `s`'s on 7 and 9 with their `v` on 8 and 10, and `m`'s
/// members on 12 and 13.
const DOC: &str = "x: 1\na:\n  - 1\n  - 2\n  - 3\ns:\n  - n: a\n    v: {p: 1, q: [1, 2]}\n  - n: b\n    v: {p: 2, q: [3, 4]}\nm:\n  k: 1\n  j: 2\n";
const COMMENTS: &str = "a:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_target_with_an_index_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 5 | (.a[1] | select(line == 4)) = 9 | .a", "[1,9,3]"),
        (".zz = 5 | (.a[1] | select(line == 0)) = 9 | .a", "[1,2,3]"),
        (".zz = 5 | (.a[-1] | select(line == 0)) = 9 | .a", "[1,2,3]"),
        (".zz = 5 | (.a[-1] | select(line == 5)) |= . + 4 | .a", "[1,2,7]"),
        (".a[0] = 5 | del(.a[-1] | select(line == 5)) | .a", "[5,2]"),
        (".a[0] = 5 | del(.a[1] | select(line == 0)) | .a", "[5,2,3]"),
        (".a += [4] | (.a[-1] | select(line == 0)) |= . + 1 | .a", "[1,2,3,5]"),
        (".zz = 5 | (.a[5] | select(line == 3)) = 9 | .a", "[1,2,3,null,null,null]"),
        (".zz = 5 | (.a[]? | select(line == 0)) = 9 | .a", "[1,2,3]"),
        (".zz = 5 | (.a[]? | select(line == 4)) += 9 | .a", "[1,11,3]"),
        (".zz = 5 | (.s[0].v | select(line == 0)) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (".zz = 5 | with(.s[0].v.q[] | select(line == 8); . = 9) | .s", r#"[{"n":"a","v":{"p":1,"q":[9,9]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (r#".a[0] = 5 | del(.["a"][] | select(line == 0)) | .a"#, "[5,2,3]"),
        (r#".a[0] = 5 | del(.["a"][] | select(line == 5)) | .a"#, "[5,2]"),
        (r#".a[0] = 5 | del(.m["k"] | select(line == 0)) | .m"#, r#"{"k":1,"j":2}"#),
        (r#".a[0] = 5 | del(.s[0]["v"].q[] | select(line == 8)) | .s"#, r#"[{"n":"a","v":{"p":1,"q":[]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_target_that_goes_on_or_asks_below_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".a[0] = 5 | (.s[] | select(line == 9) | .v.p) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":9,"q":[3,4]}}]"#),
        (".a[0] = 5 | (.s[] | select(line == 0) | .v.p) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (".a[0] = 5 | (.s[] | select(line > 5) | .w.p) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]},"w":{"p":9}},{"n":"b","v":{"p":2,"q":[3,4]},"w":{"p":9}}]"#),
        (".a[0] = 5 | (.s[] | select(line > 5) | .v.q[0]) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[9,2]}},{"n":"b","v":{"p":2,"q":[9,4]}}]"#),
        (".a[0] = 5 | (.s[] | select(line == 9) | .v[]) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":9,"q":9}}]"#),
        (".a[0] = 5 | del(.s[] | select(line == 9) | .v.q[-1]) | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3]}}]"#),
        (".a[0] = 5 | (.s[] | select(line == 9) | .v.p) += 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":11,"q":[3,4]}}]"#),
        (".a[0] = 5 | (.s[] | select(line == 9) | .v.p) |= . + 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":11,"q":[3,4]}}]"#),
        (r#".a[0] = 5 | (.s[] | select(line == 9) | .n) |= "z" | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"z","v":{"p":2,"q":[3,4]}}]"#),
        (".a[0] = 5 | with(.s[] | select(line == 9) | .v; .p = 9) | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":9,"q":[3,4]}}]"#),
        (".a[0] = 5 | (.s[] | select((.n | line) == 9)) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},9]"#),
        (".a[0] = 5 | (.s[] | select(.v | line == 0)) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (".a[0] = 5 | (.s[] | select(.v.q[1] | line == 8) | .n) = 9 | .s", r#"[{"n":9,"v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (r#".a[0] = 5 | del(.s[] | select((.v | line) == 0 or .n == "b")) | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}}]"#),
        (r#".a[0] = 5 | del(.s[] | select(line == 9) | .["v"].p) | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"q":[3,4]}}]"#),
        (r#".a[0] = 5 | del(.s[] | select(line == 0) | .["v"].p) | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (".a[0] = 5 | (.s[] | select(line == 9) | .v[]?) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":9,"q":9}}]"#),
        (".a[0] = 5 | del(.m[] | select(key | line == 12)) | .m", r#"{"j":2}"#),
        (r#".a[0] = 5 | del(.m[] | select(key == "k" and line == 12)) | .m"#, r#"{"j":2}"#),
    ])
}

/// `a`'s items are on lines 2, 3, 5 and 7. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_step_after_a_del_selects_by_line_9854() -> Result<()> {
    let doc = "a:\n  - 1\n  - x: 2\n    y: 3\n  - [4,\n     5]\n  - 6\nb: 0\n";
    check(JSON, doc, &[
        ("del(.a[0]) | del(.a[]? | select(line == 3)) | .a", "[[4,5],6]"),
        ("del(.a[0]) | del(.a[-1] | select(line == 7)) | .a", r#"[{"x":2,"y":3},[4,5]]"#),
        (".b = 5 | (.a[] | select(line == 3) | .x) |= 9 | .a", r#"[1,{"x":9,"y":3},[4,5],6]"#),
        (".b = 5 | (.a[3] | select(line == 7)) |= 9 | .a", r#"[1,{"x":2,"y":3},[4,5],9]"#),
        ("del(.a[0]) | (.a[] | select(line == 5) | .[0]) = 9 | .a", r#"[{"x":2,"y":3},[9,5],6]"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn the_comments_stay_with_their_nodes_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".new = 4 | (.a[1] | select(line == 5)) |= 9", "a:\n  # one\n  - 1 # c1\n  # two\n  - 9 # c2\n  - 3 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb\nnew: 4"),
        (".new = 4 | (.a[-1] | select(line == 6)) += 1", "a:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 4 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb\nnew: 4"),
        ("del(.a[0]) | (.a[1] | select(line == 6)) = 9", "a:\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb"),
        ("del(.a[0]) | del(.a[]? | select(line == 6))", "a:\n  # two\n  - 2 # c2\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb"),
        (".b = 1 | (.s[] | select(line == 11) | .v) |= 9", "a:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 1\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 9 # vb"),
        (".b = 1 | del(.s[] | select((.v | line) == 12))", "a:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 1\ns:\n  - n: a # na\n    v: 1 # va"),
    ])
}
