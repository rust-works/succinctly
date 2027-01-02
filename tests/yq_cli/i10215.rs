//! #10215: a write whose target selects by `parent` or `path` was dropped where the select is not
//! one the evaluator places: after `..`, or with `join` or `contains` in the condition. Every row
//! was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "d: {k: 1}\ns: {a: b}\n";
const SAME: &str = r#"{"d":{"k":1},"s":{"a":"b"}}"#;
const SEVEN: &str = r#"{"d":{"k":7},"s":{"a":"b"}}"#;
const LISTS: &str = "l: [1, 2]\nm: {x: 3}\n";

const JSON: &[&str] = &["-o", "json", "-I", "0"];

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

#[test]
#[rustfmt::skip]
fn a_write_selected_by_place_is_made_10215() -> Result<()> {
    check(JSON, &[
        (DOC, "(.. | select(path | length == 2)) = 5", r#"{"d":{"k":5},"s":{"a":5}}"#),
        (DOC, "del(.. | select(path | length == 2))", r#"{"d":{},"s":{}}"#),
        (DOC, r#"(.. | select(path | join(".") == "d.k")) = 7"#, SEVEN),
        (DOC, r#"(.d[] | select(path | contains(["k"]))) = 7"#, SEVEN),
        (DOC, r#"(.. | select(parent | has("k"))) = 7"#, SEVEN),
        (DOC, r#"(.. | select(parent(2) | has("d"))) = 7"#, r#"{"d":{"k":7},"s":{"a":7}}"#),
        (DOC, "(.. | select(path | length == 9)) = 7", SAME),
        (LISTS, r#"(.. | select(parent | tag == "!!seq")) += 10"#, r#"{"l":[11,12],"m":{"x":3}}"#),
        (LISTS, r#"del(.. | select((path | .[0]) == "m" and (path | length) == 2))"#, r#"{"l":[1,2],"m":{}}"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_del_selected_by_path_of_a_plain_path_is_made_10215() -> Result<()> {
    check(JSON, &[
        (DOC, "del(.d.k | select(path | length == 2))", r#"{"d":{},"s":{"a":"b"}}"#),
        (DOC, "del(.d[] | select(path | length == 2))", r#"{"d":{},"s":{"a":"b"}}"#),
        (DOC, r#"del(.d[] | select((path | .[1]) == "k"))"#, r#"{"d":{},"s":{"a":"b"}}"#),
        (DOC, "del(.d.k | select(path | length == 9))", SAME),
    ])
}

#[test]
fn yaml_output_keeps_the_rest_of_the_text_10215() -> Result<()> {
    check(
        &[],
        &[(
            "# h\nd: {k: 1} # t\ns:\n  a: b # u\n",
            "(.. | select(path | length == 2)) = 5",
            "# h\nd: {k: 5} # t\ns:\n  a: 5 # u",
        )],
    )
}

/// A step in the condition keeps the owned route, which answers these as yq does.
#[test]
#[rustfmt::skip]
fn a_condition_with_a_step_writes_nothing_more_10215() -> Result<()> {
    check(JSON, &[
        ("c: {v: 1, n: y}\n", r#"(.c.v | select(parent[] == 1)) style="double""#, r#"{"c":{"v":1,"n":"y"}}"#),
        ("c: {v: 1, l: [a]}\n", "del(.c.v | select(parent | .l[5] == null))", r#"{"c":{"l":["a",null,null,null,null,null]}}"#),
        ("c: {l: [a], n: y}\n", r#"(.c.l[] | select(parent["n"] == "y")) style="double""#, r#"{"c":{"l":["a"],"n":"y"}}"#),
        ("d: {k: 1}\nn: ~\n", r#"del(.[] | .[] | select(parent | has("k")))"#, r#"{"d":{},"n":[]}"#),
    ])
}
