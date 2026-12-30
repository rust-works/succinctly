//! #9475 follow-up: a comment `=` with any target keeps a right side write that computes a scalar from
//! the scalar it replaces, or that removes a mapping key. The comment is set first, as in yq.
//! Every expected output of `KEPT` is yq v4.53.3's answer.

use crate::run_yq_stdin;

type Case = (
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);
const BLOCK: &str = "n: 5 # n\ns:\n  - 4 # c4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2\n";
const ALIASED: &str = "x: &x 3\ns: [*x, 6]\nn: 5\n";

#[rustfmt::skip]
const KEPT: &[Case] = &[
    (BLOCK, &[], &[
        (r#"(.. | select(. == 4)) line_comment = (.n += 1 | "c")"#, "n: 6 # n\ns:\n  - 4 # c\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (.n -= 1 | .i[0].v *= 2 | "c")"#, "n: 4 # n\ns:\n  - 4 # c\n  - 6\ni:\n  - k: a\n    v: 2\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) head_comment = (.n |= . + 1 | "c")"#, "n: 6 # n\ns:\n  # c\n  - 4 # c4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) foot_comment = (.s[1] += 1 | "c")"#, "n: 5 # n\ns:\n  - 4 # c4\n  # c\n\n  - 7\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (.i[0].k += "z" | .s[1])"#, "n: 5 # n\ns:\n  - 4 # 6\n  - 6\ni:\n  - k: az\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (.n = (1 + .n) | "c")"#, "n: 6 # n\ns:\n  - 4 # c\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (.n |= "q" | "c")"#, "n: q # n\ns:\n  - 4 # c\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (.s[3] += 1 | "c")"#, "n: 5 # n\ns:\n  - 4 # c\n  - 6\n  - null\n  - 1\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 5)) line_comment = (.n += 1 | "c")"#, "n: 6 # c\ns:\n  - 4 # c4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#"(.. | select(line_comment == "n")) line_comment = (.n |= . * 2 | "c")"#, "n: 10 # c\ns:\n  - 4 # c4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        (r#".s[] line_comment = (.i[1].v += 1 | del(.n) | "c")"#, "s:\n  - 4 # c\n  - 6 # c\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 3"),
        (r#"(.. | select(. == 4)) line_comment = (del(.i) | "c")"#, "n: 5 # n\ns:\n  - 4 # c\n  - 6"),
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (del(.i[0].k) | "c")"#, "n: 5 # n\ns:\n  - 4 # c4\n  - 6\ni:\n  - v: 1 # c\n  - k: b\n    v: 2"),
        (r#"(.i[] | select(.k == "a") | .v) line_comment = (del(.i[0].v) | "c")"#, "n: 5 # n\ns:\n  - 4 # c4\n  - 6\ni:\n  - k: a\n  - k: b\n    v: 2"),
        (r#"(.. | select(. == 4)) line_comment = (del(.i[].v) | .n += 1 | "c")"#, "n: 6 # n\ns:\n  - 4 # c\n  - 6\ni:\n  - k: a\n  - k: b"),
        ("(.. | select(. == 2)) line_comment = (del(.n) | del(.s) | .i[0].k)", "i:\n  - k: a\n    v: 1\n  - k: b\n    v: 2 # a"),
        ("(.. | select(. == 4)) line_comment = (.n = 9)", "n: 9 # n\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
        ("(.. | select(. == 5)) line_comment = (del(.i))", "n: 5\ns:\n  - 4 # c4\n  - 6"),
        ("(.. | select(. == 4)) comments = (.n += 1)", "n: 6 # n\ns:\n  - 4\n  - 6\ni:\n  - k: a\n    v: 1\n  - k: b\n    v: 2"),
    ]),
    (ALIASED, &[], &[
        (r#"(.. | select(. == 6)) line_comment = (.n += 1 | "c")"#, "x: &x 3\ns: [*x, 6, # c\n]\nn: 6"),
        (r#"(.. | select(. == 6)) line_comment = (del(.n) | "c")"#, "x: &x 3\ns: [*x, 6, # c\n]"),
    ]),
];

/// yq keeps these writes; `limitations.md` lists them.
#[rustfmt::skip]
const STILL_DROPPED: &[Case] = &[
    (BLOCK, &["-o=json", "-I=0"], &[
        (r#"(.. | select(. == 4)) line_comment = (.n = (.i[0].v + 1) | "c") | .n"#, "5"),
        (r#"(.. | select(. == 4)) line_comment = (.n += .i[0].v | "c") | .n"#, "5"),
        ("(.. | select(. == 4)) line_comment = (.n += 1 | .n) | .n", "5"),
        (r#"(.. | select(. == 4)) line_comment = (del(.n) | .n += 1 | "c") | .n"#, "5"),
        ("(.. | select(. == 4)) line_comment = (del(.i) | .i[0].v) | .i[0].v", "1"),
        (r#"(.. | select(. == 4)) line_comment = (del(.s[1]) | "c") | .s"#, "[4,6]"),
        (r#"(.. | select(. == 4)) line_comment = (.s += [1] | "c") | .s"#, "[4,6]"),
        (r#"(.. | select(. == 4)) line_comment = (.n |= [1] | "c") | .n"#, "5"),
    ]),
    (ALIASED, &["-o=json", "-I=0"], &[
        (r#"(.. | select(. == 6)) line_comment = (.x += 1 | "c") | .x"#, "3"),
        (r#"(.. | select(. == 6)) line_comment = (del(.x) | "c") | .x"#, "3"),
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
fn computed_scalars_and_key_removals_in_a_comment_right_side_are_kept() -> anyhow::Result<()> {
    check(KEPT)
}

#[test]
fn comment_right_side_writes_that_stay_dropped() -> anyhow::Result<()> {
    check(STILL_DROPPED)
}
