//! #9475: a write inside the right side of a metadata `=` (`tag`, `style`, `anchor`, the comment
//! slots) was dropped. yq evaluates that side over the document's own nodes, so the write stays.
//! Every expected output is yq v4.53.3's answer, except where a row says that the write is dropped.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "n: 5\ns: [4, 6]\nm: {p: 1, q: [2]}\n";

fn check(args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, args)?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[rustfmt::skip]
const KEPT_WRITES: &[(&str, &str)] = &[
    (r#".n tag = (.s[0] = 9 | "!!str")"#, r#"{"n":"5","s":[9,6],"m":{"p":1,"q":[2]}}"#),
    (r#".n line_comment = (.s[0] = 9 | "c") | .s"#, "[9,6]"),
    (r#".n style = (.s[0] = 9 | "double")"#, r#"{"n":5,"s":[9,6],"m":{"p":1,"q":[2]}}"#),
    (r#".n anchor = (.s[0] += 1 | "z")"#, r#"{"n":5,"s":[5,6],"m":{"p":1,"q":[2]}}"#),
    (r#".n line_comment = (del(.s) | "c")"#, r#"{"n":5,"m":{"p":1,"q":[2]}}"#),
    (r#".s[0] tag = (.s[1] = 9 | "!!str")"#, r#"{"n":5,"s":["4",9],"m":{"p":1,"q":[2]}}"#),
    (r#".n tag = (.m.p = 9 | "!!str")"#, r#"{"n":"5","s":[4,6],"m":{"p":9,"q":[2]}}"#),
    (r#".n tag = (.n = 9 | "!!str")"#, r#"{"n":"9","s":[4,6],"m":{"p":1,"q":[2]}}"#),
];

#[rustfmt::skip]
const KEPT_WRITES_YAML: &[(&str, &str)] = &[
    (r#".n line_comment = (.s[0] = 9 | "c")"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.s[0] = 9 | .s[0])", "n: 5 # 9\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.n = 9 | .n)", "n: 9 # 9\ns: [4, 6]\nm: {p: 1, q: [2]}"),
    (r#".n line_comment = (.n + (.s[0] = 9 | "c"))"#, "n: 5 # 5c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#".n head_comment = (.s[0] = 9 | "c")"#, "n: 5\n# c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n as $v | .n line_comment = (.s[0] = 9 | $v)", "n: 5 # 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#".n line_comment = (.s[0] = 9 | ("a", "b"))"#, "n: 5 # a\ns: [9, 6]\nm: {p: 1, q: [2]}"),
];

/// yq drops the write of `|=`, which runs on a copy, and one to a key that is not there.
#[rustfmt::skip]
const DROPPED_AS_IN_YQ: &[(&str, &str)] = &[
    (r#".n tag |= (.s[0] = 9 | "!!str")"#, r#"{"n":"5","s":[4,6],"m":{"p":1,"q":[2]}}"#),
    (r#".n line_comment = (.new = 9 | "c")"#, r#"{"n":5,"s":[4,6],"m":{"p":1,"q":[2]}}"#),
];

/// Left as they were, though yq keeps each write: a target that is not one node that is there, a
/// metadata write that is not a stage at the root, a right side that is the write alone, and a
/// comment slot above or below the node that the write changes. yq keeps each of these writes.
#[rustfmt::skip]
const STILL_DROPPED: &[(&str, &str)] = &[
    (r#".s[] line_comment = (.s[0] = 9 | "c") | .s"#, "[4,6]"),
    (r#".zz line_comment = (.s[0] = 9 | "c") | .s"#, "[4,6]"),
    (r#".m | .p line_comment = (.q[0] = 9 | "c")"#, r#"{"p":1,"q":[2]}"#),
    (r#".s[5] line_comment = (.s[0] = 9 | "c") | .s[0]"#, "4"),
    (".n line_comment = (.s[0] = 9) | .s", "[4,6]"),
    (r#"select(.n line_comment = (.s[0] = 9 | "c")) | .s"#, "[4,6]"),
    (r#"(.n line_comment = (.s[0] = 9 | "c")) as $x | .s"#, "[4,6]"),
    (r#".n foot_comment = (.n = {"a": 1} | "c") | .n"#, "5"),
    (r#".m head_comment = (.m = 9 | "c") | .m.p"#, "1"),
];

/// An anchor written on an alias is left as it was: the lifted write is declined.
#[test]
fn anchor_on_an_alias_keeps_the_write_dropped() -> Result<()> {
    let doc = "b0: &x {k: 1}\nb: *x\nn: 5\n";
    for (filter, out) in [
        (r#".b anchor = (.n = 9 | "q") | .n"#, "5"),
        (r#".b anchor = (.b0.k = 9 | "q") | .b0.k"#, "1"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn metadata_right_side_keeps_its_writes() -> Result<()> {
    check(&["-o=json", "-I=0"], KEPT_WRITES)?;
    check(&[], KEPT_WRITES_YAML)
}

#[test]
fn metadata_right_side_writes_that_stay_dropped() -> Result<()> {
    check(&["-o=json", "-I=0"], DROPPED_AS_IN_YQ)?;
    check(&["-o=json", "-I=0"], STILL_DROPPED)
}
