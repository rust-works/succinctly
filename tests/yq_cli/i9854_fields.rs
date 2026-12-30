//! #9854: after an earlier write, an update whose condition reads a field or the like beside `line`
//! (`select(.n == "a" and line > 3)`), and a `with` that deletes a field, read every `line` as `0`:
//! `select(line == 0)` took each node and any other condition took none, with exit code 0.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `s`'s items are on lines 2, 4 and 6, and `m`'s members on 11 and 12.
const DOC: &str = "s:\n  - n: a\n    v: 1\n  - n: b\n    v: 2\n  - n: a\n    v: 3\n    t: [1, 2]\nd: 5\nm:\n  k: one\n  l: two\n";
/// `s`'s items are on lines 4 and 5.
const ALIAS: &str = "x: &k {v: 1, w: 2}\ny: *k\ns:\n  - {v: 1, w: 2}\n  - {v: 3, w: 4}\nz: 0\n";
/// A comment above an item belongs to it.
const COMMENTS: &str = "# h\ns:\n  # one\n  - n: a # na\n    # vv\n    v: 1 # va\n  # two\n  - n: b # nb\n    v: 2 # vb\n    w: \"3\" # wb\nd: 5 # d\n";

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
fn an_update_selects_by_a_field_and_a_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (r#".zz = 1 | (.s[] | select(.n == "a" and line > 3)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select(.n == "a" and line == 0)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select(line == 0 and .n == "a")).v += 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select(.n == "a" and line == 6)).v += .d | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":8,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select(.v > 1) | select(line == 4)).v *= 5 | .s", r#"[{"n":"a","v":1},{"n":"b","v":10},{"n":"a","v":3,"t":[1,2]}]"#),
        (r#".zz = 1 | with(.s[] | select(.n == "b" and line < 9); .v = 9) | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":9},{"n":"a","v":3,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select((.n | test("a")) and line > 3)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select((.n | length) == 1 and line == 0)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select((.n | upcase) == "A" and line > 3)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select((.n // "x") == "a" and line > 3)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select("\(.n)" == "a" and line > 3)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select(has("t") and line == 6)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (r#".zz = 1 | (.s[] | select(has("t") and line == 0)).v |= 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select(.t[0] == 1 and line == 6)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select(.zz == null and line == 4)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":9},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select((.v | line) > 5)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select((.n | line) == 0)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select(line % 4 == 0)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":9},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | (.s[] | select(.v + line > 7)).v |= 9 | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":9,"t":[1,2]}]"#),
        (r#".s += [{"n": "a", "v": 7}] | (.s[] | select(.n == "a" and line == 0)).v += 9 | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]},{"n":"a","v":16}]"#),
        (r#"del(.s[0]) | (.s[] | select(.n == "a" and line > 2)).v += 9 | .s"#, r#"[{"n":"b","v":2},{"n":"a","v":12,"t":[1,2]}]"#),
        (r#".zz = 1 | (.m[] | select(. == "two" and line == 12 and key == "l")) |= upcase | .m"#, r#"{"k":"one","l":"TWO"}"#),
        (r#".zz = 1 | (.m[] | select((key | test("k|l")) and line == 0)) |= upcase | .m"#, r#"{"k":"one","l":"two"}"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_that_deletes_a_field_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with(.s[] | select(line == 0); del(.v)) | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | with(.s[] | select(line == 4); del(.v)) | .s", r#"[{"n":"a","v":1},{"n":"b"},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | with(.s[] | select(line > 2); del(.v, .n)) | .s", r#"[{"n":"a","v":1},{},{"t":[1,2]}]"#),
        (r#".zz = 1 | with(.s[] | select(.n == "a" and line > 3); del(.v) | .q = 1) | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","t":[1,2],"q":1}]"#),
        (".zz = 1 | (.s[] | select(line == 6)) |= del(.t) | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3}]"#),
        (".zz = 1 | with(.s[] | select(line == 4); del(.none)) | .s", r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | with(.s[] | select(line == 4); del(.v)) | del(.s[][] | select(line == 0)) | .s", r#"[{"n":"a","v":1},{"n":"b"},{"n":"a","v":3,"t":[1,2]}]"#),
        (".zz = 1 | with(.s[] | select(line == 4); del(.v)) | del(.s[][] | select(line == 7)) | .s", r#"[{"n":"a","v":1},{"n":"b"},{"n":"a","t":[1,2]}]"#),
        (r#".s += [{"n": "c", "v": 7}] | with(.s[] | select(line == 0); del(.v)) | .s"#, r#"[{"n":"a","v":1},{"n":"b","v":2},{"n":"a","v":3,"t":[1,2]},{"n":"c"}]"#),
        ("del(.s[0]) | with(.s[] | select(line == 6); del(.v)) | .s", r#"[{"n":"b","v":2},{"n":"a","t":[1,2]}]"#),
    ])
}

/// The comments stay with their nodes. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_an_update_keeps_the_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (r#".d = 6 | (.s[] | select(.n == "b" and line > 0)).v |= 9"#, "# h\ns:\n  # one\n  - n: a # na\n    # vv\n    v: 1 # va\n  # two\n  - n: b # nb\n    v: 9 # vb\n    w: \"3\" # wb\nd: 6 # d"),
        (r#".d = 6 | (.s[] | select(.n == "b" and line == 0)).v |= 9"#, "# h\ns:\n  # one\n  - n: a # na\n    # vv\n    v: 1 # va\n  # two\n  - n: b # nb\n    v: 2 # vb\n    w: \"3\" # wb\nd: 6 # d"),
        (".d = 6 | with(.s[] | select(line == 0); del(.v))", "# h\ns:\n  # one\n  - n: a # na\n    # vv\n    v: 1 # va\n  # two\n  - n: b # nb\n    v: 2 # vb\n    w: \"3\" # wb\nd: 6 # d"),
        (".d = 6 | with(.s[] | select(line > 6); del(.v))", "# h\ns:\n  # one\n  - n: a # na\n    # vv\n    v: 1 # va\n  # two\n  - n: b # nb\n    w: \"3\" # wb\nd: 6 # d"),
        (r#".s += [{"n": "c", "v": 7}] | with(.s[] | select(line == 0); del(.v))"#, "# h\ns:\n  # one\n  - n: a # na\n    # vv\n    v: 1 # va\n  # two\n  - n: b # nb\n    v: 2 # vb\n    w: \"3\" # wb\n  - n: c\nd: 5 # d"),
    ])
}

/// Where nothing that the target steps to is shared. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_an_update_beside_an_alias_9854() -> Result<()> {
    check(&[], ALIAS, &[
        (".z = 1 | (.s[] | select(.v == 3 and line == 5)).w |= 9", "x: &k {v: 1, w: 2}\ny: *k\ns:\n  - {v: 1, w: 2}\n  - {v: 3, w: 9}\nz: 1"),
        (".z = 1 | (.s[] | select(.v == 3 and line == 0)).w |= 9", "x: &k {v: 1, w: 2}\ny: *k\ns:\n  - {v: 1, w: 2}\n  - {v: 3, w: 4}\nz: 1"),
        (".z = 1 | with(.s[] | select(line == 5); del(.v))", "x: &k {v: 1, w: 2}\ny: *k\ns:\n  - {v: 1, w: 2}\n  - {w: 4}\nz: 1"),
        (".z = 1 | with(.s[] | select(line == 0); del(.v))", "x: &k {v: 1, w: 2}\ny: *k\ns:\n  - {v: 1, w: 2}\n  - {v: 3, w: 4}\nz: 1"),
    ])
}
