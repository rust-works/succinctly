//! #10114: a write through an `ireduce` path goes to the key the document has. The path names `0x1F`
//! as `31`, and the write added that key. Every row was captured from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

/// Each row is an input, a filter and yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (code, out.as_str(), err.as_str()) != (0, *want, "") {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The write goes to the key as the document spells it.
#[test]
#[rustfmt::skip]
fn the_key_as_spelled_10114() -> Result<()> {
    check(&[
        ("a: x\n0x1F: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1F: 5\n"),
        ("a: x\n0x1_F: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1_F: 5\n"),
        ("a: x\n0o17: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0o17: 5\n"),
        ("a: x\n01: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n01: 5\n"),
        ("a: x\n+5: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n+5: 5\n"),
        ("a: x\n1_0: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n1_0: 5\n"),
        ("a: x\n-0: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n-0: 5\n"),
        ("a: x\n!!int 0x1F: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n!!int 0x1F: 5\n"),
    ])
}

/// Each kind of write.
#[test]
#[rustfmt::skip]
fn each_write_10114() -> Result<()> {
    check(&[
        ("a: x\n0x1F: 7 # c\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1F: 5 # c\n"),
        ("a: x\n0x1F: 7 # c\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = .a", "a: x\n0x1F: x # c\n"),
        ("a: x\n0x1F: 7 # c\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = null", "a: x\n0x1F: null # c\n"),
        ("a: x\n0x1F: 7 # c\n", "(.a as $x ireduce (.; .[] | select(. == 7))) |= . + 1", "a: x\n0x1F: 8 # c\n"),
        ("a: x\n0x1F: 7 # c\n", "(.a as $x ireduce (.; .[] | select(. == 7))) += 1", "a: x\n0x1F: 8 # c\n"),
        ("a: x\n0x1F: 7 # c\n", r#"(.a as $x ireduce (.; .[] | select(. == 7))) style = "double""#, "a: x\n0x1F: \"7\" # c\n"),
        ("a: x\n0x1F: 7 # c\n", r#"(.a as $x ireduce (.; .[] | select(. == 7))) line_comment = "hi""#, "a: x\n0x1F: 7 # hi\n"),
        ("a: x\n0x1F: 7 # c\n", r#"(.a as $x ireduce (.; .[] | select(. == 7))) tag = "!!str""#, "a: x\n0x1F: \"7\" # c\n"),
        ("a: x\n0x1F: 7 # c\n", "with((.a as $x ireduce (.; .[] | select(. == 7))); . = 9)", "a: x\n0x1F: 9 # c\n"),
        ("a: x\n0x1F: 7 # c\n", "((.a as $x ireduce (.; .[] | select(. == 7))), .a) = 5", "a: 5\n0x1F: 5 # c\n"),
        ("a: x\n0x1F: 7 # c\n", "[(.a as $x ireduce (.; .[] | select(. == 7))) = 5]", "- a: x\n  0x1F: 5 # c\n"),
        ("a: x\n0x1F: 7 # c\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5 | .z = 1", "a: x\n0x1F: 5 # c\nz: 1\n"),
        ("a: x\n0x1F: 7\n---\na: x\n31: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1F: 5\n---\na: x\n31: 5\n"),
    ])
}

/// Beside the key its value names.
#[test]
#[rustfmt::skip]
fn beside_the_decimal_key_10114() -> Result<()> {
    check(&[
        ("a: x\n0x1F: 7\n31: 8\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1F: 5\n31: 8\n"),
        ("a: x\n31: 7\n0x1F: 8\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n31: 5\n0x1F: 8\n"),
        ("a: x\n31: 7\n0x1F: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n31: 5\n0x1F: 5\n"),
        ("a: x\n\"0x1F\": 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n\"0x1F\": 5\n"),
        ("a: x\n31: 7\n", "(.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n31: 5\n"),
        ("a: x\n31: 7\n0x1F: 8\n", "(.a as $x ireduce (.; .[] | select((path | .[0]) + 1 == 32 and . == 7))) = 5", "a: x\n31: 5\n0x1F: 8\n"),
    ])
}

/// A spelled key on the way, and other sources of the path.
#[test]
#[rustfmt::skip]
fn below_a_spelled_key_10114() -> Result<()> {
    check(&[
        ("a: x\n0x1F: {b: 1}\n", r#"(.a as $x ireduce (.; .["0x1F"].b)) = 5"#, "a: x\n0x1F: {b: 5}\n"),
        ("a: x\n0x1F: {b: 1}\n", r#"(.a as $x ireduce (.; .["0x1F"].q)) = 5"#, "a: x\n0x1F: {b: 1, q: 5}\n"),
        ("a: x\n0x1F: [7, 8]\n", r#"(.a as $x ireduce (.; .["0x1F"][3])) = 5"#, "a: x\n0x1F: [7, 8, null, 5]\n"),
        ("a: x\n0x1F: [7, 8]\n", r#"(.["0x1F"][] as $x ireduce (0; $x)) |= . + 1"#, "a: x\n0x1F: [7, 9]\n"),
        ("a: x\n0x1F: {01: 7}\n", "(.a as $x ireduce (.; .[] | .[] | select(. == 7))) = 5", "a: x\n0x1F: {01: 5}\n"),
        ("a: x\n0x1F: {c: {d: 1}, e: 2}\n", "(.0x1F.c as $x ireduce (.; $x | parent | .e)) = 5", "a: x\n0x1F: {c: {d: 1}, e: 5}\n"),
        ("a: x\n0x1F: 7\n", r#"(.["0x1F"] as $x ireduce (.; $x)) = 5"#, "a: x\n0x1F: 5\n"),
        ("0x1F: 7\n01: 8\n", "(.[] as $x ireduce (0; $x)) = 5", "0x1F: 7\n01: 5\n"),
        ("0x1F: [1]\n", "(.[] as $x ireduce (0; $x | .[0])) = 5", "0x1F: [5]\n"),
        ("- {a: x, 0x1F: 7}\n- {0x1F: 9}\n", "(.[] as $x ireduce (0; $x | .[] | select(. == 9))) = 5", "- {a: x, 0x1F: 7}\n- {0x1F: 5}\n"),
        ("a: x\n0x1F: 7\n", "(.a as $x ireduce ((.a as $y ireduce (.; .[] | select(. == 7))); .)) = 5", "a: x\n0x1F: 5\n"),
        ("a: &p {0x1F: 7}\nb: *p\n", "(.a as $x ireduce (.; .b[])) = 5", "a: &p {0x1F: 5}\nb: *p\n"),
    ])
}

/// `del()` keeps the key itself, as yq does, and goes through one.
#[test]
#[rustfmt::skip]
fn del_10114() -> Result<()> {
    check(&[
        ("a: x\n0x1F: 7 # c\n", "del((.a as $x ireduce (.; .[] | select(. == 7))))", "a: x\n0x1F: 7 # c\n"),
        ("a: x\n31: 7\n0x1F: 7\n", "del((.a as $x ireduce (.; .[] | select(. == 7))))", "a: x\n31: 7\n0x1F: 7\n"),
        ("a: x\n01: 7\n\"1\": 8\n", "del((.a as $x ireduce (.; .[] | select(. == 7))))", "a: x\n01: 7\n\"1\": 8\n"),
        ("a: x\n0x1F: {b: 7, c: 8}\n", "del(.a as $x ireduce (.; .[] | .b))", "a: x\n0x1F: {c: 8}\n"),
        ("a: x\n0x1F: [7, 8]\n", "del(.0x1F[] as $x ireduce (0; $x))", "a: x\n0x1F: [7]\n"),
    ])
}
