//! #9854: after an earlier write, a `|=` that computes each value (`|= upcase`) or builds one
//! (`|= {"z": 1}`) read every `line` in its target as `0`: `select(line == 0)` took each node and
//! any other condition took none, with exit code 0.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `a`'s items are on lines 2 to 4, and `m`'s members on 6 to 8.
const DOC: &str = "a:\n  - one\n  - two\n  - 3\nm:\n  k: v\n  r: {k: 1}\n  n: 5\nd: 5\n";
/// yq puts the items of `a` on lines 3, 5 and 6: a comment above an item belongs to it.
const COMMENTS: &str =
    "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd\" # c2\n  - ef # c3\nb: 0\n";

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
fn an_update_that_computes_selects_by_line_9854() -> Result<()> {
    check(&["-o=json", "-I=0"], DOC, &[
        (r#".a += ["x"] | (.a[] | select(line == 0)) |= upcase | .a"#, r#"["one","two",3,"X"]"#),
        (r#".a += ["x"] | (.a[] | select(line == 3)) |= upcase | .a"#, r#"["one","TWO",3,"x"]"#),
        (r#".zz = "x" | (.a[] | select(line < 4)) |= . + "!" | .a"#, r#"["one!","two!",3]"#),
        (".zz = 1 | (.a[] | select(line == 4)) |= . * 2 + 1 | .a", r#"["one","two",9]"#),
        (".zz = 1 | (.a[] | select(line == 0)) |= tostring | .a", r#"["one","two",3]"#),
        (".zz = 1 | (.a[] | select(line == 4)) |= tostring | .a", r#"["one","two","3"]"#),
        (".zz = 1 | (.a[] | select(line == 4)) |= (. == 3) | .a", r#"["one","two",true]"#),
        (r#".zz = 1 | (.a[] | select(line == 3)) |= sub("t", "T") | .a"#, r#"["one","Two",3]"#),
        (r#".zz = 1 | (.a[] | select(line == 3)) |= "<\(.)>" | .a"#, r#"["one","<two>",3]"#),
        (".zz = 1 | (.a[] | select(line == 3)) |= (upcase | length) | .a", r#"["one",3,3]"#),
        (".zz = 1 | (.a[] | select(line == 0)) |= null | .a", r#"["one","two",3]"#),
        (".zz = 1 | (.a[] | select(line == 3)) |= null | .a", r#"["one",null,3]"#),
        (r#".a += [9] | (.a[] | select(line == 0)) |= {"z": [1, -2]} | .a"#, r#"["one","two",3,{"z":[1,-2]}]"#),
        (r#".zz = 1 | (.m[] | select(line == 7)) |= {"z": 1} | .m"#, r#"{"k":"v","r":{"z":1},"n":5}"#),
        (".zz = 1 | (.m[] | select(line == 0)) |= [] | .m", r#"{"k":"v","r":{"k":1},"n":5}"#),
        (r#".zz = 1 | (.m[] | select(line == 7)) |= . + {"q": 1} | .m"#, r#"{"k":"v","r":{"k":1,"q":1},"n":5}"#),
        (r#".zz = 1 | (.m[] | select(line == 7)) |= . + {"q": 1} | del(.m.r[] | select(line == 0)) | .m"#, r#"{"k":"v","r":{"k":1},"n":5}"#),
        (r#".zz = 1 | (.m[] | select(line == 7)) += {"q": 1} | .m"#, r#"{"k":"v","r":{"k":1,"q":1},"n":5}"#),
        (r#".zz = 1 | with(.m[] | select(line == 7); .k = {"b": 1} | .q = [2]) | .m"#, r#"{"k":"v","r":{"k":{"b":1},"q":[2]},"n":5}"#),
        (r#".zz = 1 | (.m[] | select(key == "n" and line == 8)) |= . + 1 | .m"#, r#"{"k":"v","r":{"k":1},"n":6}"#),
        (r#".zz = 1 | (.m[] | select(key == "k" and line == 0)) |= upcase | .m"#, r#"{"k":"v","r":{"k":1},"n":5}"#),
        (".zz = 1 | (.a[] | select(line == 2)) |= upcase | del(.a[] | select(line == 3)) | .a", r#"["ONE",3]"#),
        (".zz = 1 | (.a[] | select(line == 2)) |= upcase | [.a[] | line]", "[2,3,4]"),
    ])
}

/// The comments and styles stay with their items. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_that_computes_keeps_the_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".b = 1 | (.a[] | select(line == 6)) |= upcase", "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd\" # c2\n  - EF # c3\nb: 1"),
        (".b = 1 | (.a[] | select(line == 0)) |= upcase", "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd\" # c2\n  - ef # c3\nb: 1"),
        (r#".a += ["gh"] | (.a[] | select(line == 0)) |= upcase"#, "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd\" # c2\n  - ef # c3\n  - GH\nb: 0"),
        (r#".b = 1 | (.a[] | select(line == 5)) |= . + "!""#, "# h\na:\n  # one\n  - ab # c1\n  # two\n  - \"cd!\" # c2\n  - ef # c3\nb: 1"),
    ])
}

/// Beside an alias, where no node that the target steps to is shared, or none that it selects is an
/// alias or an anchor. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_that_computes_beside_an_alias_9854() -> Result<()> {
    check(&[], "x: &k v\ny: *k\na: [p, q]\ns: t\n", &[
        (r#".zz = "w" | (.[] | select(line == 0)) |= upcase"#, "x: &k v\ny: *k\na: [p, q]\ns: t\nzz: W"),
        (".zz = 1 | (.a[] | select(line == 3 and column > 5)) |= upcase", "x: &k v\ny: *k\na: [p, Q]\ns: t\nzz: 1"),
    ])
}

/// An update that would lose the positions below a sequence it changes still runs as written, each
/// `line` in its target being `0`. yq selects by the real lines in each.
#[test]
#[rustfmt::skip]
fn an_update_of_a_sequence_by_line_runs_as_written_9854() -> Result<()> {
    check(&["-o=json", "-I=0"], "s:\n  - [1]\n  - [2]\nb: 0\n", &[
        (".b = 1 | (.s[] | select(line == 3)) |= . + [9] | .s", "[[1],[2]]"),
        (".b = 1 | (.s[] | select(line == 3)) |= length | .s", "[[1],[2]]"),
        (".b = 1 | (.s[] | select(line == 3)) -= [2] | .s", "[[1],[2]]"),
    ])
}
