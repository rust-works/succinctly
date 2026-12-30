//! #9854: after an earlier write, a compound assignment whose right side reads the document
//! (`+= .d`), a `|=` that computes from a sequence, and an update of `..` read every `line` in their
//! targets as `0`: `select(line == 0)` took each node and any other condition took none.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 2 to 4, `m`'s members on 6 to 8 and `s`'s items on 14 and 15.
const DOC: &str = "a:\n  - one\n  - two\n  - 3\nm:\n  k: v\n  r: {k: 1}\n  n: 5\nd: 5\ne: {q: 1}\nf: [7, 8]\ng: ~\ns:\n  - [1, 2]\n  - [2, 7]\n";
/// `a`'s items are on lines 4 to 6.
const ALIAS: &str = "x: &k v\ny: *k\na:\n  - p\n  - q\n  - 3\nd: 5\ne: [7]\ns:\n  - [1]\n  - [2]\nm: {r: 1, t: {u: 1}}\n";
/// yq puts the items of `a` on lines 3, 5 and 6: a comment above an item belongs to it.
const COMMENTS: &str = "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd\" # c2\n  - ef # c3\nb: 0 # cb\nc: \"q\" # cc\n";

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
fn a_compound_assignment_of_a_read_value_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | (.a[] | select(line == 0)) += .d | .a", r#"["one","two",3]"#),
        (".zz = 1 | (.a[] | select(line == 4)) += .d | .a", r#"["one","two",8]"#),
        (".zz = 1 | (.a[] | select(line < 4)) += .m.k | .a", r#"["onev","twov",3]"#),
        (".zz = 1 | (.a[] | select(line < 4)) += .a[0] | .a", r#"["oneone","twooneone",3]"#),
        (r#".zz = 1 | (.a[] | select(line < 4)) += (.f | join("-")) | .a"#, r#"["one7-8","two7-8",3]"#),
        (r#".zz = 1 | (.a[] | select(line < 4)) += "-\(.d)" | .a"#, r#"["one-5","two-5",3]"#),
        (".zz = 1 | (.a[] | select(line == 4)) += .f[] | .a", r#"["one","two",11]"#),
        (".d as $x | .zz = 1 | (.a[] | select(line == 4)) += $x | .a", r#"["one","two",8]"#),
        (".zz = 1 | (.a[] | select(line == 0)) -= .d | .a", r#"["one","two",3]"#),
        (".zz = 1 | (.m[] | select(line == 8)) -= .d | .m", r#"{"k":"v","r":{"k":1},"n":0}"#),
        (r#".zz = 1 | (.m[] | select(key == "n" and line == 8)) *= .d | .m"#, r#"{"k":"v","r":{"k":1},"n":25}"#),
        (".zz = 1 | (.m[] | select(line == 7)) += .e | .m", r#"{"k":"v","r":{"k":1,"q":1},"n":5}"#),
        (".zz = 1 | (.m[] | select(line == 7)) *=n .e | .m", r#"{"k":"v","r":{"k":1,"q":1},"n":5}"#),
        (r#".zz = 1 | (.m[] | select(line == 0)) *=n {"q": 3} | .m"#, r#"{"k":"v","r":{"k":1},"n":5}"#),
        (".zz = 1 | (.m[] | select(line == 7) | .z) += .d | .m", r#"{"k":"v","r":{"k":1,"z":5},"n":5}"#),
        (".zz = 1 | (.s[] | select(line == 14)) += .f | .s", "[[1,2,7,8],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 14)) -= [2] | .s", "[[1],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 0)) -= [2] | .s", "[[1,2],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 15)) -= .f | .s", "[[1,2],[2]]"),
        (".zz = 1 | (.a[] | select(line == 4)) += .d | del(.a[] | select(line == 0)) | .a", r#"["one","two",8]"#),
        (".zz = 1 | (.a[] | select(line == 4)) += .d | del(.a[] | select(line == 4)) | .a", r#"["one","two"]"#),
        (".zz = 1 | (.s[] | select(line == 14)) -= [99] | del(.s[][] | select(line == 14)) | .s", "[[],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 14)) *=n [5] | del(.s[][] | select(line == 14)) | .s", "[[],[2,7]]"),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_computed_from_a_container_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | (.s[] | select(line == 14)) |= . + [9] | .s", "[[1,2,9],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 0)) |= . + [9] | .s", "[[1,2],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 14)) |= length | .s", "[2,[2,7]]"),
        (".zz = 1 | (.m[] | select(line == 7)) |= .k | .m", r#"{"k":"v","r":1,"n":5}"#),
        (".zz = 1 | (.m[] | select(line == 7)) |= (. == 3) | .m", r#"{"k":"v","r":false,"n":5}"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_of_every_node_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | (.. | select(line == 0)) |= 9", r#"{"a":["one","two",3],"m":{"k":"v","r":{"k":1},"n":5},"d":5,"e":{"q":1},"f":[7,8],"g":null,"s":[[1,2],[2,7]],"zz":9}"#),
        (".zz = 1 | (.. | select(line == 3)) |= 9 | .a", r#"["one",9,3]"#),
        (".zz = 1 | (.. | select(line == 4)) |= . * 2 | .a", r#"["one","two",6]"#),
        (".zz = 1 | (.. | select(line == 4)) += .d | .a", r#"["one","two",8]"#),
        (".zz = 1 | (.. | select(line == 7)) |= 9 | .m", r#"{"k":"v","r":9,"n":5}"#),
        (".zz = 1 | (.. | select(line == 14)) |= [6] | .s", "[6]"),
        (".zz = 1 | (.m | .. | select(line == 0)) += 2 | .m", r#"{"k":"v","r":{"k":1},"n":5}"#),
    ])
}

/// Beside an alias, a number or string that is added to keeps its line for the next write. Captured
/// from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_compound_assignment_of_a_read_value_beside_an_alias_9854() -> Result<()> {
    check(JSON, ALIAS, &[
        (".zz = 1 | (.a[] | select(line == 0)) += .d | .a", r#"["p","q",3]"#),
        (".zz = 1 | (.a[] | select(line == 6)) += .d | .a", r#"["p","q",8]"#),
        (".zz = 1 | (.a[] | select(line == 6)) += .d | del(.a[] | select(line == 0)) | .a", r#"["p","q",8]"#),
        (".zz = 1 | (.a[] | select(line == 6)) -= .d | (.a[] | select(line == 4)) = 7 | .a", r#"[7,"q",-2]"#),
    ])
}

/// The comments and styles stay with their items. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_compound_assignment_of_a_read_value_keeps_the_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".b = 1 | (.a[] | select(line == 5)) += .c", "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cdq\" # c2\n  - ef # c3\nb: 1 # cb\nc: \"q\" # cc"),
        (".b = 1 | (.a[] | select(line == 0)) += .c", "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd\" # c2\n  - ef # c3\nb: 1 # cb\nc: \"q\" # cc"),
        (".b = 1 | (.. | select(line == 5)) |= 9", "# h\na:\n  # one\n  - ab # c1\n  # two\n  - 9 # c2\n  - ef # c3\nb: 1 # cb\nc: \"q\" # cc"),
    ])
}

/// Where the items that are left stand is not known, so a later write by line is refused. yq
/// selects by the lines the items had.
#[test]
fn a_write_by_line_among_items_that_an_update_moved_is_refused_9854() -> Result<()> {
    let later = "del(.s[][] | select(line == 14))";
    for update in ["-= [1]", "|= . + [9]"] {
        let filter = format!(".zz = 1 | (.s[] | select(line == 14)) {update} | {later}");
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, DOC, JSON)?;
        assert_eq!((code, out.as_str()), (1, ""), "{filter}: {err}");
        let refusal = "cannot select what to write by line or column here";
        assert!(err.contains(refusal), "{filter}: {err}");
    }
    Ok(())
}

/// Updates that still run as written, each `line` in the target being `0`. yq selects by the real
/// lines in each.
#[test]
#[rustfmt::skip]
fn an_update_by_line_that_still_runs_as_written_9854() -> Result<()> {
    check(JSON, DOC, &[
        // It writes the sequence as it is, and the lines of its items are kept for a later write.
        (".zz = 1 | (.s[] | select(line == 14)) |= (. // 0) | .s", "[[1,2],[2,7]]"),
        (".zz = 1 | (.s[] | select(line == 14)) *=d [5] | .s", "[[1,2],[2,7]]"),
        (".zz = 1 | (.a[] | select(line == 4)) += (.d | line) | .a", r#"["one","two",3]"#),
        // A selected node below another one.
        (".zz = 1 | (.. | select(line == 14)) += [6] | .s", "[[1,2],[2,7]]"),
    ])?;
    // The sum would leave a later write by line without the positions, beside an alias.
    check(JSON, ALIAS, &[(".zz = 1 | (.s[] | select(line == 10)) += .e | .s", "[[1],[2]]")])
}
