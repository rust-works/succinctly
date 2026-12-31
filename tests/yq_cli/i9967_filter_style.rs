//! #9967: yq's `filter(f)` gives its result the flow style and tag of the node it filters, as
//! `map(select(f))` does. Each row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(filter, input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input}"
        );
    }
    Ok(())
}

#[test]
fn filter_keeps_flow_style_9967() -> Result<()> {
    let doc = "c: [3, 1, 2] # l\n";
    check(&[
        (".c | filter(. > 1)", doc, "[3, 2]\n"),
        (".c | (filter(. > 1))", doc, "[3, 2]\n"),
        (".c | filter(. > 1) | .", doc, "[3, 2]\n"),
        (".c | filter(. > 1), .c", doc, "[3, 2]\n[3, 1, 2] # l\n"),
        (
            ".d = (.c | filter(. > 1))",
            doc,
            "c: [3, 1, 2] # l\nd: [3, 2]\n",
        ),
        (
            ".c | filter(. > 1)",
            "c: {a: 3, b: 1, d: 2} # l\n",
            "[3, 2]\n",
        ),
        ("filter(. > 1)", "# h\n[3, 1, 2]\n", "[3, 2]\n"),
        (".[] | filter(. > 1)", "- [3, 1, 2]\n", "[3, 2]\n"),
        (
            "(.a, .b) | filter(. > 1)",
            "a: [3, 1, 2]\nb: [4]\n",
            "[3, 2]\n[4]\n",
        ),
        (".c | filter(.a > 1)", "c: [{a: 1}, {a: 2}]\n", "[{a: 2}]\n"),
        (
            ".c | filter(. > 0)",
            "c: [3, 1, # z\n 2]\n",
            "[3, 1, # z\n  2]\n",
        ),
    ])
}

#[test]
fn filter_tags_its_result_as_a_sequence_9967() -> Result<()> {
    check(&[
        (
            ".c | filter(. > 1)",
            "c: !foo [3, 1, 2]\n",
            "!!seq [3, 2]\n",
        ),
        (".c | filter(. > 1)", "c: !foo\n  - 3\n", "!!seq\n- 3\n"),
    ])
}

#[test]
fn filter_over_a_block_or_alias_node_stays_block_9967() -> Result<()> {
    check(&[
        (".c | filter(. > 1)", "c:\n  - 3\n  - 1\n", "- 3\n"),
        (
            ".d | filter(. > 1)",
            "c: &x [3, 1, 2]\nd: *x\n",
            "- 3\n- 2\n",
        ),
    ])
}
