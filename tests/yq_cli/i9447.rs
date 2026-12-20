//! #9447: a write inside an operand, a collection, a comma or a binding's source was dropped once that
//! part had its value. yq evaluates all of them over the document's own nodes, so the write stays.
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "n: 5\ns: [4, 6] # c\nm: {a: 1, b: [7]}\nx: &x {p: 1}\ny: *x\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        let stdout = stdout.trim_end().replace('\n', " ");
        assert_eq!((stdout.as_str(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[rustfmt::skip]
const KEPT_WRITES: &[(&str, &str)] = &[
    ("(.s[0] = 9 | 1) as $x | .", r#"{"n":5,"s":[9,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (".n as $y | (.n = 9 | 1) as $x | [$x, $y, .n]", "[1,5,9]"),
    ("(.s[] | . = 9) as $x | $x", "9 9"),
    ("(del(.m) | 1) as $x | .", r#"{"n":5,"s":[4,6],"x":{"p":1},"y":{"p":1}}"#),
    ("(.s[3] = 9 | 1) as $x | .s", "[4,6,null,9]"),
    ("(.y.p = 9 | 1) as $x | .", r#"{"n":5,"s":[4,6],"m":{"a":1,"b":[7]},"x":{"p":9},"y":{"p":9}}"#),
    (".m | (.b[0] = 9 | 1) as $x | .", r#"{"a":1,"b":[9]}"#),
    (".n + (.s[0] = 9 | 1) | parent", r#"{"n":5,"s":[9,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (".n + (.n = 9 | 1)", "10"),
    ("(.n + 0) + (.m.a = 9 | 1) | parent | .m", r#"{"a":9,"b":[7]}"#),
    ("((.n = 9 | true) and .n == 5) as $x | .n", "9"),
    ("select((.s[0] = 9 | true))", r#"{"n":5,"s":[9,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    ("select(.n == (.s[0] = 9 | 5)) | .s", "[9,6]"),
    (r#"{"a": (.s[0] = 9 | 1), "b": .s}"#, r#"{"a":1,"b":[9,6]}"#),
    (r#"{"a": .n, "b": (.s[0] = 9 | 1), "c": .s}"#, r#"{"a":5,"b":1,"c":[9,6]}"#),
    (r#"{(.s[0] = 9 | "k"): .s}"#, r#"{"k":[9,6]}"#),
    ("[.s[0], (.s[0] = 9 | 1)]", "[9,1]"),
    (".s[0], (.s[0] = 9 | 1)", "9 1"),
    (r#""\((.s[0] = 9 | 1)) \(.s[0])""#, r#""1 9""#),
    ("(.s[] = 9 | .s[]) as $x ireduce (0; . + $x)", "18"),
    (".n = 1 + (.s[0] = 9 | 1)", r#"{"n":2,"s":[9,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (".n = .n + (.n = 9 | 1)", r#"{"n":10,"s":[4,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (".n = ((.s[0] = 9 | 1) as $x | $x)", r#"{"n":1,"s":[9,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (r#".n tag = (.s[0] = 9 | "!!str")"#, r#"{"n":"5","s":[9,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (".m |= ((.b[0] = 9 | 1) as $x | .)", r#"{"n":5,"s":[4,6],"m":{"a":1,"b":[9]},"x":{"p":1},"y":{"p":1}}"#),
    (".s | map(. + (. = 9 | 1))", "[10,10]"),
    (".s[0] = 9 | (.s[1] = 8 | 1) as $x | .", r#"{"n":5,"s":[9,8],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
];

/// yq creates no key in an operand, and a value that it computed or copied before the write keeps
/// what it read.
#[rustfmt::skip]
const UNSEEN_WRITES: &[(&str, &str)] = &[
    ("(.zz = 9 | 1) as $x | .", r#"{"n":5,"s":[4,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    (r#"{"b": .s, "a": (.s[0] = 9 | 1)}"#, r#"{"b":[4,6],"a":1}"#),
    (r#"{"a": .n, "b": (.n = 9 | 1)}"#, r#"{"a":5,"b":1}"#),
    ("(.n + 0) + (.n = 9 | 1)", "6"),
    (r#""\(.s[0]) \((.s[0] = 9 | 1))""#, r#""4 1""#),
    (".s[0] as $y | (.s[0] = 9 | 1) as $x | $y", "4"),
    (".m.a + (del(.m) | 2)", "3"),
    (".n, (del(.n) | 1)", "5 1"),
    (".s[1] + (del(.s[0]) | 2)", "8"),
    (".n |= . + (.s[0] = 9 | 1)", r#"{"n":6,"s":[4,6],"m":{"a":1,"b":[7]},"x":{"p":1},"y":{"p":1}}"#),
    ("select(.s[0] = 9 | false)", ""),
];

#[test]
fn a_write_inside_an_expression_stays_in_the_document_9447() -> Result<()> {
    check(KEPT_WRITES)
}

#[test]
fn a_part_evaluated_before_the_write_keeps_its_answer_9447() -> Result<()> {
    check(UNSEEN_WRITES)
}

#[test]
fn the_document_keeps_its_presentation_and_an_error_still_ends_the_run_9447() -> Result<()> {
    let (stdout, code) = run_yq_stdin("(.s[0] = 9 | 1) as $x | .", DOC, &[])?;
    assert_eq!((stdout, code), (DOC.replace("[4", "[9"), 0));
    // A construction on a document with an alias keeps its anchor and style (#8717's route).
    let (stdout, code) = run_yq_stdin(
        r#"{"a": (.y[0] = 9 | .x)}"#,
        "x: &a [1, 2, 3]\ny: *a\n",
        &[],
    )?;
    assert_eq!((stdout.as_str(), code), ("a: &a [9, 2, 3]\n", 0));
    // A node read after the write has no line, as after any write (#9468): yq reads 3.
    let filter = "((.a | del(.b)), .a.c) | [., line]";
    let (stdout, code) = run_yq_stdin(filter, "a:\n  b: 1\n  c: 2\n", &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("[{\"c\":2},2]\n[2,0]\n", 0));
    let filter = r#"(.s[0] = error("w") | 1) as $x | ."#;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: w\n", 1)
    );
    Ok(())
}
