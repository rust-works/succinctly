//! #8997: yq reads a node as falsy only when its tag is `!!null`, or it is a `!!bool` that is
//! false, so an alias node and a node under any other tag are truthy whatever they hold.
//! succinctly read their resolved value. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const ALIAS_FALSE: &str = "x: &x false\na: *x\n";
const ALIAS_NULL: &str = "x: &x ~\na: *x\n";
const TAGGED_NULL: &str = "a: !foo ~\n";
const TAGGED_FALSE: &str = "a: !foo false\n";
const TRUTHY_NODES: [&str; 4] = [ALIAS_FALSE, ALIAS_NULL, TAGGED_NULL, TAGGED_FALSE];

fn assert_rows(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{input:?} {filter}"
        );
    }
    Ok(())
}

#[test]
fn an_alias_or_custom_tagged_node_is_truthy() -> Result<()> {
    for input in TRUTHY_NODES {
        assert_rows(
            input,
            &[
                (".a | not", "false\n"),
                (".a and true", "true\n"),
                (".a or false", "true\n"),
                ("false or .a", "true\n"),
                ("(.a | not) | not", "true\n"),
                (".a as $x | $x | not", "false\n"),
                ("[.[] | select(.)] | length", "1\n"),
                (".a | select(.) | \"kept\"", "kept\n"),
                (".a | (. // \"z\") | . == \"z\"", "false\n"),
            ],
        )?;
    }
    Ok(())
}

#[test]
fn any_and_all_count_an_alias_or_custom_tagged_element_as_truthy() -> Result<()> {
    assert_rows(
        "x: &x false\nl: [*x]\nm: [!foo ~]\nn: [false, ~]\n",
        &[
            (".l | any", "true\n"),
            (".l | all", "true\n"),
            (".l | any_c(.)", "true\n"),
            (".m | any", "true\n"),
            (".m | all", "true\n"),
            (".m | all_c(.)", "true\n"),
            (".n | any", "false\n"),
        ],
    )
}

#[test]
fn only_the_null_and_bool_tags_leave_the_value_to_decide() -> Result<()> {
    assert_rows(
        "a: !!str false\n",
        &[
            (".a | not", "false\n"),
            (".a // \"z\"", "false\n"),
            (".b | not", "true\n"),
            (".b // \"z\"", "z\n"),
        ],
    )?;
    assert_rows(
        "a: !!bool False\nb: !!null x\n",
        &[
            (".a | not", "true\n"),
            (".b | not", "true\n"),
            (".a // \"z\"", "z\n"),
            (".b // \"z\"", "z\n"),
        ],
    )
}

#[test]
fn an_untagged_null_or_false_is_still_falsy() -> Result<()> {
    for input in ["a: false\n", "a: ~\n", "a: False\n"] {
        assert_rows(input, &[(".a | not", "true\n"), (".a // \"z\"", "z\n")])?;
    }
    Ok(())
}
