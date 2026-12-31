//! #9967: a read `NAV | filter(f)` over a flow-style node prints in flow, as yq does and as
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
fn filter_read_keeps_flow_style_9967() -> Result<()> {
    let doc = "c: [3, 1, 2] # l\n";
    check(&[
        (".c | filter(. > 1)", doc, "[3, 2]\n"),
        (".c | (filter(. > 1))", doc, "[3, 2]\n"),
        (".c | map(.) | filter(. > 1)", doc, "[3, 2]\n"),
        (
            ".c | filter(. > 1)",
            "c: {a: 3, b: 1, d: 2} # l\n",
            "[3, 2]\n",
        ),
        ("filter(. > 1)", "# h\n[3, 1, 2]\n", "[3, 2]\n"),
        (".c | filter(.a > 1)", "c: [{a: 1}, {a: 2}]\n", "[{a: 2}]\n"),
        (
            ".c | filter(. > 0)",
            "c: [3, 1, # z\n 2]\n",
            "[3, 1, # z\n  2]\n",
        ),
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

/// A stage after `filter` still reads the element's own node.
#[test]
fn a_later_stage_reads_the_filtered_node_9967() -> Result<()> {
    let tagged = "c: [0, &q !t \"s\"]\n";
    let aliased = "a: &a 1\nc: [0, *a]\n";
    let mapped = "c: [0, {p: 1}]\n";
    check(&[
        (".c | filter(true) | .[1] | tag", tagged, "!t\n"),
        (".c | filter(true) | .[1] | anchor", tagged, "q\n"),
        (".c | filter(true) | .[1] | line", tagged, "1\n"),
        (".c | filter(true) | .[1] | kind", aliased, "alias\n"),
        (".c | filter(true) | .[1] | line", aliased, "2\n"),
        (".c | filter(true) | .[-1] | style", mapped, "flow\n"),
        (".c | filter(true) | .[-1]", mapped, "{p: 1}\n"),
    ])
}
