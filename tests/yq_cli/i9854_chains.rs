//! #9854: a write behind a `select` by `line` or `column`, in a pipe where a later stage asks for them
//! as well, read each as `0`, so it took every item or none, with exit code 0. Every expected value
//! is captured from yq v4.53.3, but for the `if`s, which its lexer rejects.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 3, 4 and 5, `s`'s on 7 and 9 with their `v` on 8 and 10, and `m`'s
/// members on 12 and 13.
const DOC: &str = "x: 1\na:\n  - 1\n  - 2\n  - 3\ns:\n  - n: a\n    v: {p: 1, q: [1, 2]}\n  - n: b\n    v: {p: 2, q: [3, 4]}\nm:\n  k: 1\n  j: 2\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn each_write_of_a_chain_selects_by_its_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".a[] | select(line == 5) = 9 | select(line < 4) = 8", "8\n2\n9"),
        (".a[] | select(line == 5) = 9 | select(line == 5) += 1 | select(line < 5) = 8", "8\n8\n10"),
        (".a[] | select(line == 5) |= . + 1 | select(line == 5) *= 2 | select(line != 5) -= 1", "0\n1\n8"),
        (".x = 5 | .a[] | select(line == 5) = 9 | select(line < 4) = 8", "8\n2\n9"),
        ("[.a[] | select(line == 5) = 9 | select(line < 4) = 8]", "[8,2,9]"),
        (r#".s[] | select(line == 7).n = "z" | select(line == 9).n = "y""#, "{\"n\":\"z\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"y\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
        (r#".s[] | select(key == 0).n = "z" | select(line == 9).n = "y""#, "{\"n\":\"z\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"y\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
        (".a[] | select(line == 5) = 9 | select(line < 4) = 8 | select(key == 1) = 7", "8\n7\n9"),
        (r#".s[] | select(line == 9).n = "z" | select(line == 9 and .n == "z").v = 5"#, "{\"n\":\"a\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"z\",\"v\":5}"),
        (r#".s[] | select(line == 7) = {"q": 1} | select(line == 7).q = 5"#, "{\"q\":5}\n{\"n\":\"b\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
        (r#".s[] | del(select(line == 9).v) | select(line == 7).n = "y""#, "{\"n\":\"y\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"b\"}"),
        (".s[] | select(line == 9).w = 1 | select(line == 9).w += 1 | .w | select(line == 0) += 1", "1\n3"),
        (r#".s[] | select(line == 7).n = "z" | select(line == 9).n = "y" | .v | select(line == 8).p = 5"#, "{\"p\":5,\"q\":[1,2]}\n{\"p\":2,\"q\":[3,4]}"),
        (".m | select(line == 12).k = 9 | select(column == 3).j = 8", r#"{"k":9,"j":8}"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_select_after_the_write_reads_the_line_too_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".a[] | select(line == 5) = 9 | select(line > 3)", "2\n9"),
        (".a[] | select(line == 5) = 9 | select(line > 3) | select(. > 5)", "9"),
        (".a[] | select(line == 5) = 9 | select(key > 0)", "2\n9"),
        (".a[] | select(key == 2) = 9 | select(line > 3)", "2\n9"),
        (".a[] | select(line == 5) = 9 | select(key > 0 and line == 5)", "9"),
        ("[.a[] | select(line == 5) = 9 | select(line > 3)]", "[2,9]"),
        (r#".s[] | select(line == 9).n = "z" | select(line == 9) | .n"#, r#""z""#),
        (r#".s[] | select(line == 9).n = "z" | select(line == 9 | not) | .n"#, r#""a""#),
        (".s[] | select(line == 9).v.p = 7 | .v | select(line == 10)", r#"{"p":7,"q":[3,4]}"#),
        (r#".s[] | select(line == 9).v = {"p": 7} | .v | select(line == 10)"#, r#"{"p":7}"#),
        (".s[1] | del(select(line == 9).v) | select(line == 9)", r#"{"n":"b"}"#),
    ])
}

/// A second document, and JSON input, whose nodes have no line.
#[test]
#[rustfmt::skip]
fn a_chain_reads_the_lines_of_its_input_9854() -> Result<()> {
    check(JSON, "a: [1]\nb: 1\n---\na:\n  - 1\n  - 2\n", &[
        (".a[] | select(line == 5) = 9 | select(line < 5) += 3", "4\n9\n2"),
    ])?;
    check(&["-p=json", "-o=json", "-I=0"], "{\"a\": [1,\n2],\n\"b\": 3}\n", &[
        (".a[] | select(line == 0) = 9 | select(line == 2) = 8 | select(line == 0)", "9\n9"),
    ])
}

/// Of the stages after an `if` that writes, each stands at the item. One that yq runs once over an
/// empty list (`| 1`) still does.
#[test]
#[rustfmt::skip]
fn an_if_that_writes_hands_on_the_place_9854() -> Result<()> {
    check(&["--jq-extensions", "-o=json", "-I=0"], DOC, &[
        (".a[] | if . == 3 then . = 9 else . end | line", "3\n4\n5"),
        (".a[] | if . == 3 then . = 9 else . end | select(line == 5)", "9"),
        (".a[] | if . == 3 then . = 9 else . end | select(line == 4)", "2"),
        (".a[] | if . == 3 then . = 9 else . end | . + line", "4\n6\n14"),
        (r#".s[] | if .n == "a" then (.n = "z" | .v = 1) else del(.v) end | select(line == 7)"#, r#"{"n":"z","v":1}"#),
        (".a[] | if . == 3 then . = 9 else . end | select(line == 99) | 1", "1"),
    ])
}
