//! #9475 follow-up: yq finds the target of a comment `=` before the right side writes, so the comment
//! can be set first: whatever the target is for a scalar written over a scalar or to a new list item.
//! Every expected output of `KEPT` is yq v4.53.3's answer.

use crate::run_yq_stdin;

type Rows = &'static [(&'static str, &'static str)];
type Case = (&'static str, &'static [&'static str], Rows);
const BLOCK: &str = "n: 5\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2\n";
const ALIASED: &str = "x: &x 3\ns: [*x, 6]\nn: 5\n";
const COMMENTED: &str = "n: 5 # n\ns: # s\n  - 4 # c4\n  - 6 # c6\n";

#[rustfmt::skip]
const KEPT: &[Case] = &[
    (BLOCK, &[], &[
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.i[0].k = "z" | "c")"#, "n: 5\ns:\n  - 4\n  - 6\ni:\n  - k: z\n    v: 1 # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.i[0].v = 9 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 9 # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) head_comment = (.i[0].v = 9 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 9\n    # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) foot_comment = (.i[0].k = "z" | "c")"#, "n: 5\ns:\n  - 4\n  - 6\ni:\n  - k: z\n    v: 1\n    # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.i[0].k = "z" | .n)"#, "n: 5\ns:\n  - 4\n  - 6\ni:\n  - k: z\n    v: 1 # 5\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(tag == "!!map") | .v) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 1 # c\n  - k: b\n    v: 2 # c"),
        (r#"(.i[] | select(key == 0) | .v) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 1 # c\n  - k: b\n    v: 2"),
        (r#"(select(.n == 5) | .n) line_comment = (.n = 9 | "c")"#, "n: 9 # c\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.s[-1] | select(. == 6)) line_comment = (.s[3] = 1 | "c")"#, "n: 5\ns:\n  - 4\n  - 6 # c\n  - null\n  - 1\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.n, .s[]) line_comment = (.s[3] = 1 | "c")"#, "n: 5 # c\ns:\n  - 4 # c\n  - 6 # c\n  - null\n  - 1\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.n, .zz) line_comment = (.s[0] = 9 | "c")"#, "n: 5 # c\ns:\n  - 9\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2\nzz: null # c"),
        (r#"(.n, .zz) line_comment = (del(.i) | "c")"#, "n: 5 # c\ns:\n  - 4\n  - 6\nzz: null # c"),
        (r#"(.. | select(. == 4)) line_comment = (.n = 9 | "c")"#, "n: 9\ns:\n  - 4 # c\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (.s[0] = 7 | .s[3] = 1 | "c")"#, "n: 5\ns:\n  - 7 # c\n  - 6\n  - null\n  - 1\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(tag == "!!int")) line_comment = (.i[1].v = 7 | .s[1])"#, "n: 5 # 6\ns:\n  - 4 # 6\n  - 6 # 6\ni:\n  - k: a\n    v: 1 # 6\n  - k: b\n    v: 7 # 6"),
        ("(.. | select(. == 4)) line_comment = (.n = 9 | .i[1].k)", "n: 9\ns:\n  - 4 # b\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.zz // .n) line_comment = (.s[0] = 9 | "c")"#, "n: 5 # c\ns:\n  - 9\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2\nzz: null"),
        (r#".s[] line_comment = (.s[3] = .n | "c")"#, "n: 5\ns:\n  - 4 # c\n  - 6 # c\n  - null\n  - 5\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#".s[] line_comment = (.s[0] = 7 | "c")"#, "n: 5\ns:\n  - 7 # c\n  - 6 # c\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
    ]),
    (BLOCK, &["-o=json", "-I=0"], &[
        (r#".zz[] line_comment = (.s[0] = 9 | "c") | .s"#, "[9,6]"),
        (r#".n[] line_comment = (.s[0] = 9 | "c") | .s"#, "[9,6]"),
        (r#".n.zz line_comment = (.s[0] = 9 | "c") | .s"#, "[9,6]"),
        (r#"(.s[] | select(parent | .[0] == 4)) line_comment = (.s[0] = 9 | "c") | .s"#, "[9,6]"),
    ]),
    // Writes that change what a later one finds, under a plain path.
    ("n: 5\ns: [4, 6, 8]\nm: {p: 1, q: 3}\n", &["-o=json", "-I=0"], &[
        (r#".n line_comment = (del(.s[0]) | del(.s[0]) | "c")"#, "{\"n\":5,\"s\":[8],\"m\":{\"p\":1,\"q\":3}}"),
        (r#".n line_comment = (del(.s[2]) | del(.s[0]) | "c")"#, "{\"n\":5,\"s\":[6],\"m\":{\"p\":1,\"q\":3}}"),
        (r#".n line_comment = (del(.s[0]) | .s[0] = 9 | "c")"#, "{\"n\":5,\"s\":[9,8],\"m\":{\"p\":1,\"q\":3}}"),
        (r#".n line_comment = (.s[3] = 1 | del(.s[0]) | "c")"#, "{\"n\":5,\"s\":[6,8,1],\"m\":{\"p\":1,\"q\":3}}"),
        (r#".n line_comment = (.s = [1, 2] | .s[0] = 9 | "c")"#, "{\"n\":5,\"s\":[9,2],\"m\":{\"p\":1,\"q\":3}}"),
        (r#".n line_comment = (.m = {"p": 1} | .m.p = 2 | "c")"#, "{\"n\":5,\"s\":[4,6,8],\"m\":{\"p\":2}}"),
        (r#".n line_comment = (del(.m.p) | .m = {"z": 1} | "c")"#, "{\"n\":5,\"s\":[4,6,8],\"m\":{\"z\":1}}"),
        (r#".s[] line_comment = (del(.m) | del(.m) | "c")"#, "{\"n\":5,\"s\":[4,6,8]}"),
        (r#".s[] line_comment = (.m.p = {"z": 1} | .m = {"p": 1} | "c")"#, "{\"n\":5,\"s\":[4,6,8],\"m\":{\"p\":1}}"),
    ]),
    (COMMENTED, &[], &[
        (r#"(.s[] | select(line_comment == "c4")) line_comment = (.s[0] = 9 | "c")"#, "n: 5 # n\ns: # s\n  - 9 # c\n  - 6 # c6"),
        (r#"(.. | select(. == 6)) line_comment = (.n = 9 | "c")"#, "n: 9 # n\ns: # s\n  - 4 # c4\n  - 6 # c"),
    ]),
    (ALIASED, &[], &[
        (r#"(.. | select(. == 6)) line_comment = (.n = 9 | "c")"#, "x: &x 3\ns: [*x, 6, # c\n]\nn: 9"),
    ]),
];

/// Where the write may move or replace what the comment is set on, or what is assigned or commented
/// may be read too early, the write is still dropped; `limitations.md` lists these.
#[rustfmt::skip]
const STILL_DROPPED: &[Case] = &[
    (BLOCK, &["-o=json", "-I=0"], &[
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (.i[0] = 9 | "c") | .i[0].v"#, "1"),
        (r#"(.. | select(. == 4)) line_comment = (del(.s[0]) | "c") | .s"#, "[4,6]"),
        (r#"(.. | select(. == 4)) line_comment = (.n = {"a": 1} | "c") | .n"#, "5"),
        (r#"(.. | select(. == 4)) line_comment = (.n = .s[1] | "c") | .n"#, "5"),
        ("(.. | select(. == 4)) line_comment = (.n = 9 | .n) | .n", "5"),
        (r#".s[] line_comment = (del(.n) | .n = 9 | "c") | .n"#, "5"),
        (r#"(.. | select(. == 4)) line_comment = (.i[1].k = "z" | .i[1].k) | .i[1].k"#, r#""b""#),
        (r#"(.n, .zz) line_comment = (del(.s[0]) | del(.s[0]) | "c") | .s"#, "[4,6]"),
        (r#".s[] line_comment = (.s[3] = (.n + 1) | "c") | .s"#, "[4,6]"),
        (r#"(.. | select(. == 4)) line_comment = (.n += 1 | "c") | .n"#, "5"),
    ]),
    (ALIASED, &["-o=json", "-I=0"], &[
        (r#"(.. | select(. == 6)) line_comment = (.x = 9 | "c") | .x"#, "3"),
        (r#"(.s[] | select(. == 6)) line_comment = (.s[3] = .x | "c") | .s"#, "[3,6]"),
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
fn a_comment_set_before_the_right_side_writes_keeps_them() -> anyhow::Result<()> {
    check(KEPT)
}

#[test]
fn right_side_writes_that_may_move_a_commented_node_stay_dropped() -> anyhow::Result<()> {
    check(STILL_DROPPED)
}
