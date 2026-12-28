//! #9475 follow-up: `tag =` / `style =` / `anchor =` find their target after the right side ran, a
//! comment `=` finds it before, and a metadata write in the right side of `=` or an `as` body stays.
//! Every expected output of `KEPT` is yq v4.53.3's answer.

use crate::run_yq_stdin;

type Rows = &'static [(&'static str, &'static str)];
type Case = (&'static str, &'static [&'static str], Rows);
const FLOW: &str = "n: 5\ns: [4, 6]\nm: {p: 1, q: [2]}\n";
const BLOCK: &str = "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\n";
const ALIASED: &str = "x: &x 3\ns: [*x, 6]\nn: 5\n";
const COMMENTED: &str = "n: 5 # n\ns:\n  # h\n  - 4 # c4\n  - 6 # c6\nm: 1\n";

#[rustfmt::skip]
const KEPT: &[Case] = &[
    (BLOCK, &[], &[
        (r#".s[] tag = (.s[3] = 1 | "!!str")"#, "n: 5\ns:\n  - \"4\"\n  - \"6\"\n  - \"null\"\n  - \"1\"\nm:\n  p: 1\n  q: [2]"),
        (r#".s[-1] style = (.s[3] = 1 | "double")"#, "n: 5\ns:\n  - 4\n  - 6\n  - null\n  - \"1\"\nm:\n  p: 1\n  q: [2]"),
        (r#".s[-1] tag = (del(.s[1]) | "!!str")"#, "n: 5\ns:\n  - \"4\"\nm:\n  p: 1\n  q: [2]"),
        (r#".s[5] style = (.s[-1] = 0 | "double")"#, "n: 5\ns:\n  - 4\n  - 0\n  - null\n  - null\n  - null\n  - \"null\"\nm:\n  p: 1\n  q: [2]"),
        (r#".s[-1] anchor = (.s[3] = 1 | "a")"#, "n: 5\ns:\n  - 4\n  - 6\n  - null\n  - &a 1\nm:\n  p: 1\n  q: [2]"),
        (r#".m.p style = (.m = {"p": 3} | "double")"#, "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: \"3\""),
        (r#".n style = (del(.n) | "double")"#, "s:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\nn: \"null\""),
        (r#"(.s[] | select(. == 9)) style = (.s[0] = 9 | "double")"#, "n: 5\ns:\n  - \"9\"\n  - 6\nm:\n  p: 1\n  q: [2]"),
        (r#".s[] line_comment = (.s[3] = 1 | "c")"#, "n: 5\ns:\n  - 4 # c\n  - 6 # c\n  - null\n  - 1\nm:\n  p: 1\n  q: [2]"),
        (r#".s[-1] line_comment = (.s[3] = 1 | "c")"#, "n: 5\ns:\n  - 4\n  - 6 # c\n  - null\n  - 1\nm:\n  p: 1\n  q: [2]"),
        (r#".s[-2] line_comment = (del(.s[1]) | "c")"#, "n: 5\ns:\n  - 4 # c\nm:\n  p: 1\n  q: [2]"),
        (r#".s[5] line_comment = (.s[-1] = 0 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\n  - null\n  - null\n  - null\n  - 0 # c\nm:\n  p: 1\n  q: [2]"),
        (r#".s[-1] head_comment = (.s[3] = 1 | "c")"#, "n: 5\ns:\n  - 4\n  # c\n  - 6\n  - null\n  - 1\nm:\n  p: 1\n  q: [2]"),
        (r#".n = (.m.p line_comment = (.s[0] = 9 | "c") | 7)"#, "n: 7\ns:\n  - 9\n  - 6\nm:\n  p: 1 # c\n  q: [2]"),
        (r#".n = (.m line_comment = (.s[0] = 9 | "c") | .s[0])"#, "n: 9\ns:\n  - 9\n  - 6\nm:\n  p: 1\n  q: [2]"),
        (r#".n += (.m.p style = (.s[0] = 9 | "double") | .s[0])"#, "n: 14\ns:\n  - 9\n  - 6\nm:\n  p: \"1\"\n  q: [2]"),
        (r#".n = (1 as $x | .m.p line_comment = (.s[0] = 9 | "c") | 7)"#, "n: 7\ns:\n  - 9\n  - 6\nm:\n  p: 1 # c\n  q: [2]"),
        (r#".s[-1] = (.n style = (.s[0] = 9 | "double") | 7)"#, "n: \"5\"\ns:\n  - 9\n  - 7\nm:\n  p: 1\n  q: [2]"),
        (r#".zz = (.m.p line_comment = (.s[0] = 9 | "c") | 7)"#, "n: 5\ns:\n  - 9\n  - 6\nm:\n  p: 1 # c\n  q: [2]\nzz: 7"),
        (r#".m | .p = (.q line_comment = (.q[0] = 9 | "c") | 7)"#, "p: 7\nq: [9] # c"),
        (r#".m |= (.p = (.q line_comment = (.q[0] = 9 | "c") | 7))"#, "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 7\n  q: [9] # c"),
        (r#".m |= (.p += (.q line_comment = (.q[0] = 9 | "c") | 7))"#, "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 8\n  q: [9] # c"),
    ]),
    (FLOW, &[], &[
        (r#"select((1 as $x | .n line_comment = (.s[0] = 9 | "c")))"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
        (r#"select((.n as $x | .n line_comment = (.s[0] = 9 | "c")))"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
        (r#"[1 as $x | .n line_comment = (.s[0] = 9 | "c")]"#, "- n: 5 # c\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
        (r#"[1 as $x | .zz line_comment = (.s[0] = 9 | "c")]"#, "- n: 5\n  s: [9, 6]\n  m: {p: 1, q: [2]}\n  zz: null # c"),
        (r#"{"a": (.m as $x | .n line_comment = (.s[0] = 9 | "c") | .n)}"#, "a: 5 # c"),
        (r#"(1 as $x | .n line_comment = (.s[0] = 9 | "c")), .s"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}\n[9, 6]"),
    ]),
    (BLOCK, &["-o=json", "-I=0"], &[
        (r#".s[] tag = (.s[3] = 1 | "!!str")"#, "{\"n\":5,\"s\":[\"4\",\"6\",\"null\",\"1\"],\"m\":{\"p\":1,\"q\":[2]}}"),
        (r#".m.p tag = (.m = {"p": 3} | "!!str")"#, "{\"n\":5,\"s\":[4,6],\"m\":{\"p\":\"3\"}}"),
        (r#".zz tag = (.n = length | "!!str")"#, "{\"n\":3,\"s\":[4,6],\"m\":{\"p\":1,\"q\":[2]},\"zz\":\"null\"}"),
        (r".zz tag = (.s[0] = 9 | (keys | .[0]))", "{\"n\":5,\"s\":[9,6],\"m\":{\"p\":1,\"q\":[2]},\"zz\":null}"),
        (r#".n.zz tag = (.s[0] = 9 | "!!str")"#, "{\"n\":5,\"s\":[9,6],\"m\":{\"p\":1,\"q\":[2]}}"),
        (r#".n = (.m.p tag = (.s[0] = 9 | "!!str") | 7)"#, "{\"n\":7,\"s\":[9,6],\"m\":{\"p\":\"1\",\"q\":[2]}}"),
        (r#".n = (.zz tag = (.s[0] = 9 | "!!str") | 7)"#, "{\"n\":7,\"s\":[9,6],\"m\":{\"p\":1,\"q\":[2]}}"),
        (r#"[1 as $x | .n tag = (.s[0] = 9 | "!!str") | .n]"#, "[\"5\"]"),
        (r#".s[5] line_comment = (.s[-1] = 0 | "c") | .s"#, "[4,6,null,null,null,0]"),
    ]),
    (ALIASED, &[], &[
        (r#".s[] style = (.s[0] += 1 | "")"#, "x: &x 3\ns: [*x, 6]\nn: 5"),
        (r#".s[] style = (.s | .[0] += 1 | "")"#, "x: &x 3\ns: [*x, 6]\nn: 5"),
        (r#".s[] style = (.s[0] = 9 | "double")"#, "x: &x 3\ns: [\"9\", \"6\"]\nn: 5"),
    ]),
    (COMMENTED, &[], &[
        (r#".s[] line_comment = (.s[3] = 1 | "c")"#, "n: 5 # n\ns:\n  # h\n  - 4 # c\n  - 6 # c\n  - null\n  - 1\nm: 1"),
        (r#".s[] tag = (del(.s[0]) | "!!str")"#, "n: 5 # n\ns:\n  - \"6\" # c6\nm: 1"),
    ]),
];

/// yq keeps these writes; `limitations.md` lists them.
#[rustfmt::skip]
const STILL_DROPPED: Rows = &[
    (r#".n = (.m.p line_comment = (.s[0] = 9 | "c") | .m.p) | .s"#, "[4,6]"),
    (r#".s[] = (.n line_comment = (.m.p = 9 | "c") | 7) | .m.p"#, "1"),
    (r#"select(.n = (.m.p line_comment = (.s[0] = 9 | "c") | 7)) | .s"#, "[4,6]"),
    (r#"[(1, 2) as $x | .n line_comment = (.s[0] = 9 | "c") | .s] | .[0]"#, "[4,6]"),
    (r#"[.n as $x | .n line_comment = (.s[0] = 9 | "c") | [$x, .s]] | .[0]"#, "[5,[4,6]]"),
    (r#".s[-1] line_comment = (del(.s[0]) | "c") | .s"#, "[4,6]"),
    (r#".s[] line_comment = (.s[3] = .n | "c") | .s"#, "[4,6]"),
];

fn check(doc: &str, args: &[&str], rows: Rows) -> anyhow::Result<()> {
    let mut wrong = Vec::new();
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        if (stdout.trim_end(), code) != (*out, 0) {
            wrong.push(format!(
                "{filter}: exit {code}, {stdout:?}, expected {out:?}"
            ));
        }
    }
    anyhow::ensure!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn metadata_right_side_writes_follow_the_order_yq_finds_the_target_in() -> anyhow::Result<()> {
    let wrong: Vec<String> = KEPT
        .iter()
        .filter_map(|&(doc, args, rows)| check(doc, args, rows).err())
        .map(|error| error.to_string())
        .collect();
    anyhow::ensure!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn metadata_right_side_writes_that_stay_dropped() -> anyhow::Result<()> {
    check(FLOW, &["-o=json", "-I=0"], STILL_DROPPED)
}
