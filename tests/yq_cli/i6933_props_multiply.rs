//! #6933: the product (`*`) of two constructed mappings keeps the comments of the nodes its entries
//! were made from, in `to_props` and in the YAML of a product that reads a variable.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: 1 # ca\nb: 2 # cb\nbare: 3\ns: \"q\" # cs\nm: # lm\n  # hx\n  k: 5 # ck\n  j: \"w\" # cj\nfm: {k: 1, j: 'r'} # cfm\nl:\n  - 1 # c0\n  # h1\n  - \"u\"\nfl: [1, \"2\"] # cfl\nn: ~ # cn\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn props_of_a_mapping_product_keep_source_comments_6933() -> Result<()> {
    check(&[
        ("{\"x\": .a} * {\"y\": .s} | to_props", "# ca\nx = 1\n\n# cs\ny = q\n\n"),
        ("{\"x\": .a} * {\"y\": .s} * {\"z\": .n} | to_props", "# ca\nx = 1\n\n# cs\ny = q\n\n# cn\nz = ~\n\n"),
        ("{\"x\": .a} * {\"y\": .m} | to_props", "# ca\nx = 1\n\n# hx ck\ny.k = 5\n\n# cj\ny.j = w\n\n"),
        ("{\"x\": 5} * {\"y\": .fm, \"z\": .b} | to_props", "x = 5\ny.k = 1\ny.j = r\n\n# cb\nz = 2\n\n"),
        ("{} * {\"x\": .a} | to_props", "# ca\nx = 1\n\n"),
        ("{} * {\"x\": .l} | to_props", "# c0\nx.0 = 1\n\n# h1\nx.1 = u\n\n"),
        ("{\"x\": .a} * {} | to_props", "# ca\nx = 1\n\n"),
    ])
}

/// The right operand's node replaces the left one's, and an entry that gets no node has no comment.
#[test]
#[rustfmt::skip]
fn a_replaced_entry_takes_the_right_operands_comment_6933() -> Result<()> {
    check(&[
        ("{\"x\": .a} * {\"x\": .s} | to_props", "# cs\nx = q\n\n"),
        ("{\"x\": .m} * {\"x\": .s} | to_props", "# cs\nx = q\n\n"),
        ("{\"x\": .bare} * {\"x\": 5} | to_props", "x = 5\n\n"),
        ("{\"x\": .a} * {\"x\": .fm} | to_props", "x.k = 1\nx.j = r\n\n"),
    ])
}

/// An entry that is a mapping on both sides is merged, entry by entry.
#[test]
#[rustfmt::skip]
fn a_merged_mapping_keeps_the_comments_of_its_own_entries_6933() -> Result<()> {
    check(&[
        ("{\"x\": {\"k\": .a}} * {\"x\": {\"j\": .b}} | to_props", "# ca\nx.k = 1\n\n# cb\nx.j = 2\n\n"),
        ("{\"x\": {\"k\": .a}} * {\"x\": {\"k\": .b, \"j\": .s}} | to_props", "# cb\nx.k = 2\n\n# cs\nx.j = q\n\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn yaml_of_a_mapping_product_keeps_its_entries_as_written_6933() -> Result<()> {
    check(&[
        ("{\"x\": .a} as $v | $v * {\"y\": .s}", "x: 1 # ca\ny: \"q\" # cs\n"),
        ("{\"x\": .a} as $v | $v * {\"y\": .s} | to_yaml", "x: 1 # ca\ny: \"q\" # cs\n\n"),
        ("{\"x\": .a} as $v | $v * {\"y\": .s} | to_entries", "- key: x\n  value: 1 # ca\n- key: y\n  value: \"q\" # cs\n"),
        ("{\"x\": .a} as $v | $v * {\"x\": .s}", "x: \"q\" # cs\n"),
        ("{\"x\": .a} as $v | $v * {\"x\": .fl}", "x: [1, \"2\"] # cfl\n"),
        ("{\"x\": .fm} as $v | $v * {\"y\": .a}", "x: {k: 1, j: 'r'} # cfm\ny: 1 # ca\n"),
        ("{\"x\": .a} as $v | $v * {\"y\": .m}", "x: 1 # ca\ny:\n  # hx\n  k: 5 # ck\n  j: \"w\" # cj\n"),
        ("{\"x\": .a} as $v | $v * {\"y\": .fm}", "x: 1 # ca\ny:\n  k: 1\n  j: 'r'\n"),
        ("{\"x\": {\"k\": .a}} as $v | $v * {\"x\": {\"j\": .s}}", "x:\n  k: 1 # ca\n  j: \"q\" # cs\n"),
    ])
}

/// yq writes a flow mapping that `*` brings into the first entry as a block.
#[test]
fn a_flow_mapping_multiplied_into_the_first_entry_prints_as_a_block_6933() -> Result<()> {
    let (stdout, _, code) =
        run_yq_stdin_with_stderr("{} as $v | $v * {\"x\": .m}", "m: {k: 1} # cm\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("x:\n  k: 1\n", 0));
    Ok(())
}
