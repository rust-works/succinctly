//! #4712: a write after an earlier write whose target is several paths in a `,`, some of them selected
//! by `line`. Each `line` there was `0`, so `del(.a, (.[] | select(line < 6)))` deleted every member.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s members are on lines 3 and 4, `d` on 5, and `s`'s items on 7, 8 and 9.
const DOC: &str = "x: 1\na:\n  b: 1\n  c: 2\nd: 5\ns:\n  - 1\n  - 2\n  - 3\n";
/// yq puts the items of `a` on lines 3, 5 and 6, and the members of `c` on 10 and 11.
const COMMENTS: &str = "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0 # cb\nc:\n  # p\n  p: 1 # cp\n  q: 2 # cq\n";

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
fn each_path_of_a_comma_selects_by_line_4712() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 5 | del(.zz, (.a[] | select(line == 3)))", r#"{"x":1,"a":{"c":2},"d":5,"s":[1,2,3]}"#),
        (".zz = 5 | del(.a, (.[] | select(line < 6)))", r#"{"s":[1,2,3]}"#),
        (".zz = 5 | del(.q, (.a[] | select(line == 0)))", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | del((.zz, .s[]) | select(line == 7 or line == 0))", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[2,3]}"#),
        (".zz = 5 | del(.s[], (.s[] | select(line == 7)))", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[],"zz":5}"#),
        (".zz = 5 | (.d, (.a[] | select(line == 3)), (.s[] | select(line > 8))) = 9", r#"{"x":1,"a":{"b":9,"c":2},"d":9,"s":[1,2,9],"zz":5}"#),
        (".zz = 5 | ((.a[], .s[]) | select(line == 0)) = 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | ((.a, .s) | .[] | select(line == 3)) = 9", r#"{"x":1,"a":{"b":9,"c":2},"d":5,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | ((.a[], (.s[], .d)) | select(line == 5 or line == 9)) = 0", r#"{"x":1,"a":{"b":1,"c":2},"d":0,"s":[1,2,0],"zz":5}"#),
        (".zz = 5 | (.q, (.a[] | select(line == 3))) |= . + 1", r#"{"x":1,"a":{"b":2,"c":2},"d":5,"s":[1,2,3],"zz":5,"q":1}"#),
        (".zz = 5 | ((.d, .zz) | select(line == 0)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":9}"#),
        (".zz = 5 | (.a.b, (.a[] | select(line == 3))) += 1", r#"{"x":1,"a":{"b":3,"c":2},"d":5,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | ((.a[], .s[]) | select(line < 8)) *= 3", r#"{"x":1,"a":{"b":3,"c":6},"d":5,"s":[3,2,3],"zz":5}"#),
        (".zz = 5 | ((.a[], .d) | select(line == 5) | select(. == 5)) -= 1", r#"{"x":1,"a":{"b":1,"c":2},"d":4,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | with((.a[], .s[]) | select(line < 8); . = 9)", r#"{"x":1,"a":{"b":9,"c":9},"d":5,"s":[9,2,3],"zz":5}"#),
        (".zz = 5 | ((.a[], .s[]) | select(line == 99)) = 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | ((.a[], .s[]) | select(line == 99)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":5}"#),
        (".s += [4] | (.d, (.s[] | select(line == 0))) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":9,"s":[1,2,3,9]}"#),
        (".s += [4] | del(.zz, (.s[] | select(line == 0)))", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3]}"#),
        ("del(.s[0]) | (.d, (.s[] | select(line == 9))) += 1", r#"{"x":1,"a":{"b":1,"c":2},"d":6,"s":[2,4]}"#),
        (r#".zz = {"k": 1} | ((.zz[] | select(line == 0)), .zz.q) += 1"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":{"k":2,"q":1}}"#),
        (".s |= reverse | (.d, (.a[] | select(line == 4))) = 9", r#"{"x":1,"a":{"b":1,"c":9},"d":9,"s":[3,2,1]}"#),
        (".s |= reverse | (.d, (.a[] | select(line == 4))) |= 9", r#"{"x":1,"a":{"b":1,"c":9},"d":9,"s":[3,2,1]}"#),
    ])
}

/// The comments stay with their nodes. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_comma_selected_by_line_keeps_the_comments_4712() -> Result<()> {
    check(&[], COMMENTS, &[
        ("del(.a[0]) | del(.b, (.a[] | select(line == 6)), (.c[] | select(line == 10)))", "# h\na:\n  # two\n  - 2 # c2\nc:\n  q: 2 # cq"),
        ("del(.a[0]) | (.b, (.a[] | select(line == 6))) = 9", "# h\na:\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 9 # cb\nc:\n  # p\n  p: 1 # cp\n  q: 2 # cq"),
        (".b = 2 | ((.a[], .c[]) | select(line > 6)) |= 9", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 2 # cb\nc:\n  # p\n  p: 9 # cp\n  q: 9 # cq"),
        (".new = 2 | (.b, (.a[] | select(line == 5))) += 1", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 3 # c2\n  - 3 # c3\nb: 1 # cb\nc:\n  # p\n  p: 1 # cp\n  q: 2 # cq\nnew: 2"),
        (".new = 2 | with((.a[], .c[]) | select(line > 6); . = 9)", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0 # cb\nc:\n  # p\n  p: 9 # cp\n  q: 9 # cq\nnew: 2"),
    ])
}

/// Where a step creates what it misses, one path is below another, or a `[]` comes after a path that
/// adds a key to the same mapping, the write runs as written.
/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_comma_that_literal_paths_may_not_spell_runs_as_written_4712() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 5 | (.d, (.yy[] | select(line == 3))) = 9", r#"{"x":1,"a":{"b":1,"c":2},"d":9,"s":[1,2,3],"zz":5,"yy":[]}"#),
        (".zz = 5 | (.d, (.yy.k | select(line == 3))) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":9,"s":[1,2,3],"zz":5,"yy":{"k":null}}"#),
        (".zz = 5 | (.a, (.a[] | select(line == 3))) = 9", r#"{"x":1,"a":9,"d":5,"s":[1,2,3],"zz":5}"#),
        (".zz = 5 | (.a, (.a[] | select(line == 3))) |= 9", r#"{"x":1,"a":9,"d":5,"s":[1,2,3],"zz":5}"#),
        (r#".zz = {"k": 1} | (.zz.q, (.zz[] | select(line == 0))) += 1"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":{"k":2,"q":2}}"#),
        (r#".zz = {"k": 1} | (.zz.q, (.zz[] | select(line == 0))) |= . + 1"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":{"k":2,"q":2}}"#),
        (r#".zz = {"k": 1} | (.zz.q, (.zz[] | select(line == 0))) -= 1"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":{"k":0,"q":0}}"#),
        (r#".zz = {"k": 1} | (.zz | (.q, (.[] | select(line == 0)))) += 1"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":{"k":2,"q":2}}"#),
        (r#".zz = {"k": 1} | with((.zz.q, (.zz[] | select(line == 0))); . += 1)"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,3],"zz":{"k":2,"q":2}}"#),
    ])
}
