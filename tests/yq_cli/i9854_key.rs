//! #9854: after an earlier write, a `=` or an update whose target reads `key` as well as `line` read
//! each `line` as `0`, so `select(key == "k" and line == 0)` took the node, with exit code 0.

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
fn an_assignment_selects_by_key_and_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 0)) = 9 | .m"#, r#"{"k":1,"j":2}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 12)) = 9 | .m"#, r#"{"k":9,"j":2}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "j") | select(line == 0)) = 9 | .m"#, r#"{"k":1,"j":2}"#),
        (r#".a[0] = 5 | (.m[] | select(line > 0) | select(key == "j")) = 9 | .m"#, r#"{"k":1,"j":9}"#),
        (".a[0] = 5 | (.m[] | select(key | line == 12)) = 9 | .m", r#"{"k":9,"j":2}"#),
        (".a[0] = 5 | (.m[] | select(key | line == 0)) = 9 | .m", r#"{"k":1,"j":2}"#),
        (".a[0] = 5 | (.s[] | select(.v | key | line == 10)) = 9 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},9]"#),
        (".a[0] = 5 | (.a[] | select(key == 1 and line == 0)) = 9 | .a", "[5,2,3]"),
        (".a[0] = 5 | (.a[-1] | select(key == 2 and line == 5)) = 9 | .a", "[5,2,9]"),
        (r#".a[0] = 5 | (.m["k"] | select(key == "k" and line == 0)) = 9 | .m"#, r#"{"k":1,"j":2}"#),
        (r#".a[0] = 5 | (.m[]? | select(key == "k" and line == 12)) = 9 | .m"#, r#"{"k":9,"j":2}"#),
        (".a[0] = 5 | (.s[] | select(key == 1 and line == 9) | .v.p) = 7 | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b","v":{"p":7,"q":[3,4]}}]"#),
        (r#".a[0] = 5 | (.x, (.m[] | select(key == "k" and line == 12))) = 9 | [.x, .m]"#, r#"[9,{"k":9,"j":2}]"#),
        (".a[0] = 5 | (.m[] | select((path | length) == 2 and line == 12)) = 9 | .m", r#"{"k":9,"j":2}"#),
        (r#".m.z = 5 | (.m[] | select(key != "k" and line == 0)) = 9 | .m"#, r#"{"k":1,"j":2,"z":9}"#),
        (r#".m | .z = 1 | (.[] | select(key == "k" and line == 12)) = 9"#, r#"{"k":9,"j":2,"z":1}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 12)) = 9 | [.m[] | line]"#, "[12,13]"),
        ("del(.a[0]) | (.a[] | select(key == 0 and line == 4)) = 9 | .a", "[9,3]"),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_selects_by_key_and_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 0)) |= 9 | .m"#, r#"{"k":1,"j":2}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 12)) |= 9 | .m"#, r#"{"k":9,"j":2}"#),
        (".a[0] = 5 | (.m[] | select(key | line == 13)) |= 9 | .m", r#"{"k":1,"j":9}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 12)) |= . + 4 | .m"#, r#"{"k":5,"j":2}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 0)) += 9 | .m"#, r#"{"k":1,"j":2}"#),
        (r#".a[0] = 5 | (.m[] | select(key != "k" and line == 13)) += 9 | .m"#, r#"{"k":1,"j":11}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "j" and line > 5)) *= 3 | .m"#, r#"{"k":1,"j":6}"#),
        (r#".a[0] = 5 | with(.m[] | select(key == "k" and line == 0); . = 9) | .m"#, r#"{"k":1,"j":2}"#),
        (".a[0] = 5 | with(.s[] | select(key == 0 and line == 7) | .v; .p = 9) | .s", r#"[{"n":"a","v":{"p":9,"q":[1,2]}},{"n":"b","v":{"p":2,"q":[3,4]}}]"#),
        (r#".m.z = 5 | (.m[] | select(key != "z" and line == 0)) |= 9 | .m"#, r#"{"k":1,"j":2,"z":5}"#),
        (r#".m | .z = 1 | (.[] | select(key == "k" and line == 12)) |= 9"#, r#"{"k":9,"j":2,"z":1}"#),
    ])
}

/// Where the positions are not resolved (no earlier write, the body of an update), and in a document
/// with an alias, `key` is still read where the node stands. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_target_left_as_written_still_reads_its_key_9854() -> Result<()> {
    check(JSON, DOC, &[
        (r#"(.m[] | select(key == "k" and line == 12)) = 9 | .m"#, r#"{"k":9,"j":2}"#),
        (r#"with(.m; (.[] | select(key == "k" and line == 12)) = 9) | .m"#, r#"{"k":9,"j":2}"#),
        (r#"with(.m; .z = 1 | (.[] | select(key == "k" and line != 5)) = 9) | .m"#, r#"{"k":9,"j":2,"z":1}"#),
        (r#".m |= (.z = 1 | (.[] | select(key == "k" and line != 5)) |= 9) | .m"#, r#"{"k":9,"j":2,"z":1}"#),
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line == 12)) = key | .m"#, r#"{"k":1,"j":2}"#),
    ])?;
    check(JSON, &format!("{DOC}z: &q 1\ny: *q\n"), &[
        (r#".a[0] = 5 | (.m[] | select(key == "k" and line != 5)) = 9 | .m"#, r#"{"k":9,"j":2}"#),
        (r#".m | .z = 1 | (.[] | select(key == "k" and line != 5)) = 9"#, r#"{"k":9,"j":2,"z":1}"#),
        (r#".m | .z = 1 | (.[] | select(key == "k" and line != 5)) |= 9"#, r#"{"k":9,"j":2,"z":1}"#),
        (r#".m | .z = 1 | (.[] | select(key == "k" and line != 5)) += 9"#, r#"{"k":10,"j":2,"z":1}"#),
    ])
}

/// A write by `key` and `line` further in leaves the `line` and `path` of an update of its own as they
/// are. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_around_such_a_write_reads_its_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (r#"with(.s[]; .ln = line | with(.v; (.[] | select(key == "p" and line != 99)) = 9)) | .s"#, r#"[{"n":"a","v":{"p":9,"q":[1,2]},"ln":7},{"n":"b","v":{"p":9,"q":[3,4]},"ln":9}]"#),
        (r#".s[] |= (.ln = line | .v |= ((.[] | select(key == "p" and line != 99)) = 9)) | .s"#, r#"[{"n":"a","v":{"p":9,"q":[1,2]},"ln":7},{"n":"b","v":{"p":9,"q":[3,4]},"ln":9}]"#),
        (r#"with(.s[]; .ln = (.v | path) | with(.v; (.[] | select(key == "p" and line != 99)) = 9)) | .s"#, r#"[{"n":"a","v":{"p":9,"q":[1,2]},"ln":["s",0,"v"]},{"n":"b","v":{"p":9,"q":[3,4]},"ln":["s",1,"v"]}]"#),
        (r#".s[] |= [line, [(.v[] | select(key == "p" and line != 99)) = 9]] | .s"#, r#"[[7,[{"n":"a","v":{"p":9,"q":[1,2]}}]],[9,[{"n":"b","v":{"p":9,"q":[3,4]}}]]]"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn the_comments_stay_where_key_and_line_select_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".b = 1 | (.s[] | select(key == 1 and line == 11) | .v) = 9", "a:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 1\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 9 # vb"),
        ("del(.a[0]) | (.a[] | select(key == 1 and line == 6)) = 9", "a:\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb"),
        (".new = 4 | (.a[] | select(key == 1 and line == 5)) |= 9", "a:\n  # one\n  - 1 # c1\n  # two\n  - 9 # c2\n  - 3 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb\nnew: 4"),
        (".new = 4 | (.a[] | select(key == 1 and line == 0)) |= 9", "a:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0\ns:\n  - n: a # na\n    v: 1 # va\n  - n: b # nb\n    v: 2 # vb\nnew: 4"),
    ])
}
