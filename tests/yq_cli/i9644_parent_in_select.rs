//! #9644: `parent` or `path` inside the condition of a `select` named nothing where the select was in
//! the path of a write, which dropped the write. Every row was captured from yq v4.53.3, but for
//! those of `a_write_still_dropped_9644`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const MAP: &str = "c: {n: y, v: 2}\n";
const LIST: &str = "l: [{k: 1}, {k: 2}]\n";
const ALIAS: &str = "a: &x {n: x, v: 1}\nb: *x\n";
const TAGGED: &str = "d: [!!null d0, !!bool d1, 3]\n";

const SAME_MAP: &str = r#"{"c":{"n":"y","v":2}}"#;
const SAME_LIST: &str = r#"{"l":[{"k":1},{"k":2}]}"#;
const SAME_ALIAS: &str = r#"{"a":{"n":"x","v":1},"b":{"n":"x","v":1}}"#;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

const JSON: &[&str] = &["-o", "json", "-I", "0"];

#[test]
#[rustfmt::skip]
fn a_write_reaches_what_a_place_selects_9644() -> Result<()> {
    let nine = r#"{"c":{"n":"y","v":9}}"#;
    check(JSON, &[
        (MAP, r#"(.c.v | select(parent | .n == "y")) = 9"#, nine),
        (MAP, r#"(.c.v | select(parent | .n == "y")) += 7"#, nine),
        (MAP, r#"with(.c.v | select(parent | .n == "y"); . = 9)"#, nine),
        (MAP, r#".c.n = "y" | (.c.v | select(parent | .n == "y")) = 9"#, nine),
        (MAP, r#"(.c.v | select(parent | key == "c")) = 9"#, nine),
        (MAP, r#"(.c.v | select(parent | .[] == "y")) = 9"#, nine),
        (MAP, r#"(.c.v | select((parent | .n == "y") and key == "v")) = 9"#, nine),
        (MAP, r#"(.c.v | select(. == 2) | select(parent(2) | has("c"))) = 9"#, nine),
        (MAP, r#"(.c.v | select(path | .[1] == "v")) = 9"#, nine),
        (MAP, r#"(.c.v | select(parent | .n == "q")) = 9"#, SAME_MAP),
        (MAP, r#"del(.c.v | select(parent | .n == "y"))"#, r#"{"c":{"n":"y"}}"#),
        (LIST, "(.l[] | select(parent | length == 2)) = 9", r#"{"l":[9,9]}"#),
        (LIST, "(.l[] | select(parent | .[0].k == 1) | .k) = 9", r#"{"l":[{"k":9},{"k":9}]}"#),
        (LIST, "(.l[].k | select(parent | .k == 1)) = 9", r#"{"l":[{"k":9},{"k":2}]}"#),
        (LIST, "(.l[].k | select(parent | .k == 1) | parent | .z) = 9", r#"{"l":[{"k":1,"z":9},{"k":2}]}"#),
    ])
}

/// These keep the condition on the bare value, which answers as yq does.
#[test]
#[rustfmt::skip]
fn a_condition_that_is_not_placed_writes_nothing_more_9644() -> Result<()> {
    check(JSON, &[
        (ALIAS, r#"(.b | select((parent | .a.n == "x") and length == 2)) = 9"#, SAME_ALIAS),
        (ALIAS, r#"(.b | select((parent | .a.n == "x") and tag == "!!map")) = 9"#, SAME_ALIAS),
        (LIST, "(.l[].k | select(parents | length == 2)) = 9", SAME_LIST),
        (LIST, "(.l[].k | select([parents] | length == 1)) = 9", r#"{"l":[{"k":9},{"k":9}]}"#),
        (LIST, "(.l[].z | select(parent | length == 1)) = 9", r#"{"l":[{"k":1,"z":null},{"k":2,"z":null}]}"#),
        (LIST, ".l[] | (.k | select(path | length == 1)) = 9", "{\"k\":1}\n{\"k\":2}"),
        (MAP, "(.c | select((.v | select(path | length == 1)) = 9 | .v == 9) | .v) = 5", SAME_MAP),
        (MAP, r#"(.c.v | select(parent[] == "y")) = 9"#, SAME_MAP),
        (MAP, r#"(.c.v | select(parent["n"] == "y")) = 9"#, SAME_MAP),
        (MAP, r#"(.c.v | select(parent(1)["n"] == "y")) = 9"#, SAME_MAP),
        (LIST, "(.l[].k | select(parent(2)[0].k == 1)) = 9", SAME_LIST),
        ("c: {f: True, v: 1}\n", "(.c.v | select(parent | .f == true)) = 9", r#"{"c":{"f":true,"v":1}}"#),
    ])
}

/// Known differences: yq writes every node these name, the last row only the first of its two.
#[test]
#[rustfmt::skip]
fn a_write_still_dropped_9644() -> Result<()> {
    check(JSON, &[
        (ALIAS, r#"(.b.v | select(parent | .n == "x")) = 9"#, SAME_ALIAS),
        (MAP, r#"with(.c; (.v | select(parent | .n == "y")) = 9)"#, r#"{"c":{"n":"y","v":2}}"#),
        (MAP, r#"(.c.v | select(parent.n == "y")) = 9"#, SAME_MAP),
        (MAP, r#"(.c.v | select(parent.[] == "y")) = 9"#, SAME_MAP),
        (MAP, r#"(.c.v | select(parent | length == 2)) = 9 | eval(".")"#, SAME_MAP),
        (LIST, "(.l[].z | select(parent | length == 2)) = 9", r#"{"l":[{"k":1,"z":null},{"k":2,"z":null}]}"#),
        (LIST, ".l[] | (.k | select(parent | .k == 1)) = 9", "{\"k\":1}\n{\"k\":2}"),
    ])
}

#[test]
#[rustfmt::skip]
fn yaml_output_replaces_only_the_selected_text_9644() -> Result<()> {
    check(&[], &[
        ("d: [a, b]\n", r#"(.d[] | select(parent | length == 2)) = "M""#, "d: [M, M]"),
        ("# h\nc: {n: y, v: 2} # t\n", r#"(.c.v | select(parent | .n == "y")) = 9"#, "# h\nc: {n: y, v: 9} # t"),
        (TAGGED, r#"(.d[] | select(parent | length == 3)) = "M""#, "d: [M, M, M]"),
        (TAGGED, "(.d[1] | select(parent | .[2] == 3)) = 7", "d: [!!null d0, 7, 3]"),
    ])
}
