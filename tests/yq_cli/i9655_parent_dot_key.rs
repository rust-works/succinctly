//! #9655: `parent.k` in the condition of a `select` on the path of a write dropped the write, since
//! `parent["k"]`, at which yq finds nothing, has the same tree. Every row was captured from yq
//! v4.53.3, but for those of `a_known_difference_9655`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const MAP: &str = "c: {n: y, v: 2, s: [y]}\n";
const SAME: &str = r#"{"c":{"n":"y","v":2,"s":["y"]}}"#;
const NINE: &str = r#"{"c":{"n":"y","v":9,"s":["y"]}}"#;
const LIST: &str = "l: [{k: 1}, {k: 2}]\n";

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} on {doc}"
        );
    }
    Ok(())
}

const JSON: &[&str] = &["-o", "json", "-I", "0"];

#[test]
#[rustfmt::skip]
fn a_dotted_step_behind_parent_is_read_9655() -> Result<()> {
    check(JSON, &[
        ("a: {k: x, d: {e: 1}}\n", r#"(.a.d | select(parent.k == "x")) = 9"#, r#"{"a":{"k":"x","d":9}}"#),
        (MAP, r#"(.c.v | select(parent.n == "y")) = 9"#, NINE),
        (MAP, r#"((.c.v | select(parent.n == "y")) = 9)"#, NINE),
        (MAP, r#"((.c.v | select(parent.n == "y"))) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent.n == "y")) |= . + 7"#, NINE),
        (MAP, r#"(.c.v | select(parent.n == "y")) += 7"#, NINE),
        (MAP, r#"with(.c.v | select(parent.n == "y"); . = 9)"#, NINE),
        (MAP, r#".c.n = "y" | (.c.v | select(parent.n == "y")) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent.n == "y") | select(parent(2).c.v == 2)) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent.["n"] == "y")) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent.[] == "y")) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent.s[0] == "y")) = 9"#, NINE),
        (MAP, r#"(.c.v | select("y" == parent(1).n)) = 9"#, NINE),
        (MAP, "(.c.v | select(parent.v == 2 and key == \"v\")) = 9", NINE),
        (MAP, "(.c.v | select(parent.n | length == 1)) = 9", NINE),
        (MAP, "(.c.v | select(parent.zz == null)) = 9", NINE),
        (MAP, r#"(.c.v | select(parent.n == "q")) = 9"#, SAME),
        (MAP, r#"(.c.v | select([parent.n] == ["y"])) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent.n != "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent.n != "q")) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent.n == "y" | not)) = 9"#, SAME),
        (LIST, "(.l[].k | select(parent.k != 1)) = 9", r#"{"l":[{"k":1},{"k":9}]}"#),
        (LIST, "(.l[].k | select(parent.k == 1)) = 9", r#"{"l":[{"k":9},{"k":2}]}"#),
        (LIST, "(.l[] | select(parent.[0].k == 1) | .k) = 9", r#"{"l":[{"k":9},{"k":9}]}"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_bracket_right_behind_parent_finds_nothing_9655() -> Result<()> {
    check(JSON, &[
        (MAP, r#"(.c.v | select(parent["n"] == "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent ["n"] == "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent["s"].[0] == "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent(1)["n"] == "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent[] == "y")) = 9"#, SAME),
        (MAP, "(.c.v | select(parent[0] == null)) = 9", SAME),
        (MAP, r#"(.c.v | select(parent.n == "y" and parent["n"] == "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent["n"] != "y")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent["n"] != "q")) = 9"#, SAME),
        (MAP, r#"(.c.v | select(parent["n"] == "q" | not)) = 9"#, SAME),
        (MAP, r#"((.c.v | select(parent(1)["n"] | not))) = 9"#, SAME),
        (MAP, r#"(.c.v | select("q" != parent["n"])) = 9"#, NINE),
        (MAP, r#"(.c.v | select(parent["n"] != "q")) = 8 | (.c.v | select(key == "v")) = 9"#, NINE),
    ])
}

/// yq compares a boolean by its text.
#[test]
#[rustfmt::skip]
fn a_spelled_boolean_of_the_parent_is_not_true_9655() -> Result<()> {
    let yes = "c: {f: !!bool yes, v: 1}\n";
    let same = r#"{"c":{"f":true,"v":1}}"#;
    check(JSON, &[
        (yes, "(.c.v | select(parent.f == true)) = 9", same),
        (yes, "(.c.v | select((parent).f == true)) = 9", same),
        ("c: {f: True, v: 1}\n", "(.c.v | select(parent.f == true)) = 9", same),
        ("c: {f: true, v: 1}\n", "(.c.v | select(parent.f == true)) = 9", r#"{"c":{"f":true,"v":9}}"#),
    ])
}

/// An unrelated `True` leaves the condition unread, and one that yq answers with no must not turn into
/// a write of every node because `parent` is empty where it is not read.
#[test]
#[rustfmt::skip]
fn an_unread_condition_selects_nothing_9655() -> Result<()> {
    let doc = "a: True\nl: [{n: x, e: true, v: 1}, {n: x, e: true, v: 2}]\n";
    let same = r#"{"a":true,"l":[{"n":"x","e":true,"v":1},{"n":"x","e":true,"v":2}]}"#;
    check(JSON, &[
        (doc, "(.l[].v | select(parent.e != true)) = 9", same),
        (doc, "(.l[].v | select((parent).e != true)) = 9", same),
        (doc, "(.l[].v | select((parent).e == true | not)) = 9", same),
        (doc, r#"(.l[].v | select(parent.n != "x")) = 9"#, same),
        (doc, r#"(.l[].v | select((parent).n != "x")) = 9"#, same),
        (doc, r#"(.l[].v | select((parent).n == "x" | not)) = 9"#, same),
        (doc, r#"(.l[].v | select(. == "q" or (parent).n != "x")) = 9"#, same),
        (doc, "(.l[].v | select(parent.v == 2)) = 9", r#"{"a":true,"l":[{"n":"x","e":true,"v":1},{"n":"x","e":true,"v":9}]}"#),
    ])
}

/// Known differences: yq writes 9 for the dotted form, behind a navigation and beside an
/// unrelated `True` too, and writes into a mapping that `parent["k"]` stands on.
#[test]
#[rustfmt::skip]
fn a_known_difference_9655() -> Result<()> {
    check(JSON, &[
        (MAP, r#"(.c.v | select(parent.n == "y")) = 9 | (.c.v | select(parent["n"] == "y")) = 8"#, SAME),
        (MAP, r#".c | (.v | select(parent.n == "y")) = 9"#, r#"{"n":"y","v":2,"s":["y"]}"#),
        (MAP, r#"(.c.v | select(parent.n != "q")) = 9 | (.c.v | select(parent["n"] == "y")) = 8"#, SAME),
        ("a: True\nc: {n: y, v: 2}\n", r#"(.c.v | select(parent.n == "y")) = 9"#, r#"{"a":true,"c":{"n":"y","v":2}}"#),
        ("c: {n: y, v: {e: 1}}\n", r#"(.c.v | select(parent["n"] != "y")) = 9"#, r#"{"c":{"n":"y","v":{"e":1}}}"#),
        ("c: {v: 1, s: null}\n", "(.c.v | select(parent.s[0] == null)) = 9", r#"{"c":{"v":9,"s":null}}"#),
    ])
}

#[test]
fn yaml_output_keeps_the_rest_of_the_text_9655() -> Result<()> {
    check(
        &[],
        &[(
            "# h\nc: {n: y, v: 2} # t\n",
            r#"(.c.v | select(parent.n == "y")) = 9"#,
            "# h\nc: {n: y, v: 9} # t",
        )],
    )
}
