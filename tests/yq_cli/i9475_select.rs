//! #9475 follow-up: a comment `=` whose target is narrowed by `select` or is a comma of paths, and
//! an `anchor =` with any target, keep the writes made in their right side.
//! Every expected output of `KEPT` is yq v4.53.3's answer.

use crate::run_yq_stdin;

type Rows = &'static [(&'static str, &'static str)];
type Case = (&'static str, &'static [&'static str], Rows);
const BLOCK: &str =
    "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2\n";
const ALIASED: &str = "x: &x 3\ns: [*x, 6]\nn: 5\n";
const COMMENTED: &str = "n: 5 # n\ns: # s\n  - 4 # c4\n  - 6 # c6\n";
const DOCS: &str = "n: 5\nw: [1]\n---\nn: 6\nw: [2]\n";

#[rustfmt::skip]
const KEPT: &[Case] = &[
    (BLOCK, &[], &[
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1 # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a").v) line_comment = (.n = 9 | .n)"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1 # 9\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.n = 9 | .i[1].k)"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1 # b\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .zz) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n    zz: null # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a")) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - # c\n    k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "none") | .v) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.v > 0) | select(.k == "b") | .v) head_comment = (.n += 1 | "c")"#, "n: 6\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2\n    # c"),
        ("(.i[] | select(.v > 0) | .v) line_comment = (.n += 1 | .n)", "n: 6\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1 # 6\n  - k: b\n    v: 2 # 6"),
        (r#"(.i[] | select(.k | test("^a")) | .v) comments = (.s[3] = 1 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\n  - null\n  - 1\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1 # c\n    # c\n\n    # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.v == 1 or .k == "b") | .v) line_comment = (.n = 9)"#, "n: 9\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(has("v")) | .v) line_comment = (.n = 9 | .s[0] = 8 | "c")"#, "n: 9\ns:\n  - 8\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1 # c\n  - k: b\n    v: 2 # c"),
        ("(.s[] | select(. == 4)) line_comment = (.m | .p = 9 | .p)", "n: 5\ns:\n  - 4 # 9\n  - 6\nm:\n  p: 9\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#".n as $x | (.s[] | select(. < $x)) line_comment = (.m.p = 9 | "c")"#, "n: 5\ns:\n  - 4 # c\n  - 6\nm:\n  p: 9\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#".m | (.q[] | select(. == 2)) line_comment = (.p = 9 | "c")"#, "p: 9\nq: [2, # c\n]"),
        (r#".m |= ((.q[] | select(. == 2)) line_comment = (.p = 9 | "c"))"#, "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 9\n  q: [2, # c\n  ]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#".i[] | (.v | select(. == 1)) line_comment = (.k = "z" | "c")"#, "k: z\nv: 1 # c\nk: z\nv: 2"),
        (r#"(.n, .m.p) line_comment = (.s[0] = 9 | "c")"#, "n: 5 # c\ns:\n  - 9\n  - 6\nm:\n  p: 1 # c\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.n, .m.p) head_comment = (.s[0] = 9 | "c")"#, "n: 5\n# c\ns:\n  - 9\n  - 6\nm:\n  p: 1\n  # c\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        ("(.n, .m.p) line_comment = (.n = 9 | .n)", "n: 9 # 9\ns:\n  - 4\n  - 6\nm:\n  p: 1 # 9\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.n, .m.p) line_comment = (del(.i) | "c")"#, "n: 5 # c\ns:\n  - 4\n  - 6\nm:\n  p: 1 # c\n  q: [2]"),
        (r#"(.n, (.s[] | select(. == 4))) line_comment = (.m.p = 9 | "c")"#, "n: 5 # c\ns:\n  - 4 # c\n  - 6\nm:\n  p: 9\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) anchor = (.i[0].v = 9 | "a")"#, "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: &a 9\n  - k: b\n    v: 2"),
        (r#"(.s[] | select(. == 9)) anchor = (.s[0] = 9 | "a")"#, "n: 5\ns:\n  - &a 9\n  - 6\nm:\n  p: 1\n  q: [2]\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
    ]),
    (BLOCK, &["-o=json", "-I=0"], &[
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.n = 9 | "c") | .n"#, "9"),
        (r#"(.n, .m.p) line_comment = (.s[0] = 9 | "c") | .s"#, "[9,6]"),
    ]),
    (ALIASED, &[], &[
        (r#"(.s[] | select(. == 6)) line_comment = (.n = 9 | "c")"#, "x: &x 3\ns: [*x, 6, # c\n]\nn: 9"),
        // yq drops an `op=` on an alias, and the alias stays.
        (r#"(.n | select(. == 5)) line_comment = (.s[0] += 1 | "c")"#, "x: &x 3\ns: [*x, 6]\nn: 5 # c"),
        (r#"(.n, .s[1]) line_comment = (.s[0] += 1 | "c")"#, "x: &x 3\ns: [*x, 6, # c\n]\nn: 5 # c"),
        (r#"(.n | select(. == 5)) line_comment = (.s[0] = 7 | "c")"#, "x: &x 3\ns: [7, 6]\nn: 5 # c"),
    ]),
    (COMMENTED, &[], &[
        (r#"(.s[] | select(. == 4)) line_comment = (.n = 9 | "c")"#, "n: 9 # n\ns: # s\n  - 4 # c\n  - 6 # c6"),
    ]),
    (DOCS, &[], &[
        (r#"(.w[] | select(. == 2)) line_comment = (.n = 9 | "c")"#, "n: 9\nw: [1]\n---\nn: 9\nw: [2, # c\n]"),
    ]),
];

/// yq keeps these writes; `limitations.md` lists them.
#[rustfmt::skip]
const STILL_DROPPED: &[Case] = &[
    (BLOCK, &["-o=json", "-I=0"], &[
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.i[0].v = 9 | "c") | .i[0].v"#, "1"),
        (r#"(.i[] | select(.k == "a") | .zz) line_comment = (.n = 9 | (.i[0] | keys | length)) | .n"#, "5"),
        (r#"(.i[] | select(tag == "!!map") | .v) line_comment = (.n = 9 | "c") | .n"#, "5"),
        (r#"(.s[] | select(parent | .[0] == 4)) line_comment = (.n = 9 | "c") | .n"#, "5"),
        (r#"(.s[-1] | select(. == 6)) line_comment = (.s[3] = 1 | "c") | .s"#, "[4,6]"),
        (r#"(.n, .s[]) line_comment = (.s[3] = 1 | "c") | .s"#, "[4,6]"),
        (r#"(.n, .zz) line_comment = (.s[0] = 9 | "c") | .s"#, "[4,6]"),
        (r#"(.. | select(. == 4)) line_comment = (.n = 9 | "c") | .n"#, "5"),
        (r#"select((.s[] | select(. == 4)) line_comment = (.n = 9 | "c")) | .n"#, "5"),
    ]),
    (ALIASED, &["-o=json", "-I=0"], &[
        (r#"(.s[] | select(. == 3)) line_comment = (.x = 9 | "c") | .x"#, "3"),
        (r#"(.s[] | select(. == 6)) anchor = (.n = 9 | "a") | .n"#, "5"),
        (r#"(.n | select(. == 5)) line_comment = (.s[0] |= 7 | "c") | .s"#, "[3,6]"),
    ]),
];

fn check(cases: &[Case]) -> anyhow::Result<()> {
    let mut wrong = Vec::new();
    for (doc, args, rows) in cases {
        for (filter, out) in *rows {
            let (stdout, code) = run_yq_stdin(filter, doc, args)?;
            if (stdout.trim_end(), code) != (*out, 0) {
                wrong.push(format!(
                    "{filter}: exit {code}, {stdout:?}, expected {out:?}"
                ));
            }
        }
    }
    anyhow::ensure!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn narrowed_and_comma_targets_keep_right_side_writes() -> anyhow::Result<()> {
    check(KEPT)
}

#[test]
fn narrowed_and_comma_targets_that_still_drop_the_write() -> anyhow::Result<()> {
    check(STILL_DROPPED)
}
