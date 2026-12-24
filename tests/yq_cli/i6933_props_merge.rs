//! #6933: the sum of two constructed mappings keeps the comments of the nodes its entries were
//! made from, in `@props` / `to_props` and in the YAML of a sum that reads a variable.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const PROPS: &str =
    "a: 1 # c\nb:\n  # hb\n  d: 2 # cd\ne: True # ce\nf:\n  - x # cx\n  # hy\n  - y\nn: ~ # cn\n";

const YAML: &str = "a: 1 # c\ns: \"q\" # d\nm: {k: 1} # cm\nw:\n  k: 1\n  k: 2\n";

fn check(doc: &str, rows: &[(&[&str], &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (flags, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn props_of_a_mapping_sum_keep_source_comments_6933() -> Result<()> {
    check(PROPS, &[
        (&[], "{\"x\": .a} + {\"y\": .e} | to_props", "# c\nx = 1\n\n# ce\ny = True\n\n"),
        (&["-o=json"], "{\"x\": .a} + {\"y\": .e} | @props", "\"# c\\nx = 1\\n\\n# ce\\ny = True\\n\"\n"),
        (&[], "{\"x\": .a} + {\"y\": .e} + {\"z\": .n} | @props", "# c\nx = 1\n\n# ce\ny = True\n\n# cn\nz = ~\n\n"),
        (&[], "{} + {\"x\": .a} | @props", "# c\nx = 1\n\n"),
        (&[], "{\"x\": .a} + {\"y\": 5} | @props", "# c\nx = 1\ny = 5\n\n"),
        (&[], "{\"y\": 5} + {\"x\": .a} | @props", "y = 5\n\n# c\nx = 1\n\n"),
        (&[], "{\"x\": .b} + {\"y\": .f} | @props", "# hb cd\nx.d = 2\n\n# cx\ny.0 = x\n\n# hy\ny.1 = y\n\n"),
        (&[], "[{\"x\": .a} + {\"y\": .e}] | @props", "# c\n0.x = 1\n\n# ce\n0.y = True\n\n"),
    ])
}

/// The right operand's value replaces the left one's, comment and all: the left one's comment
/// never stays above a value it was not written on.
#[test]
#[rustfmt::skip]
fn a_replaced_entry_takes_the_right_operands_comment_6933() -> Result<()> {
    check(PROPS, &[
        (&[], "{\"x\": .a} + {\"x\": .e} | @props", "# ce\nx = True\n\n"),
        (&[], "{\"x\": .a} + {\"x\": 5} | @props", "x = 5\n\n"),
        (&[], "{\"x\": .a} + {\"x\": 1} | @props", "x = 1\n\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn yaml_of_a_mapping_sum_keeps_its_entries_as_written_6933() -> Result<()> {
    check(YAML, &[
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .s}", "x: 1 # c\ny: \"q\" # d\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .s} | to_yaml", "x: 1 # c\ny: \"q\" # d\n\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .s} | to_entries", "- key: x\n  value: 1 # c\n- key: y\n  value: \"q\" # d\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"x\": .s}", "x: \"q\" # d\n"),
        (&[], "{\"x\": 5} as $v | $v + {\"x\": .m}", "x: {k: 1} # cm\n"),
        // Entries that would not line up keep no comment, and the sum its value.
        (&[], "{\"x\": .a} as $v | $v + .w | length", "2\n"),
    ])
}

/// yq prints a flow mapping built into a later entry as a block, wherever the sum puts it.
#[test]
fn a_flow_mapping_moved_to_the_front_prints_as_a_block_6933() -> Result<()> {
    check(
        "a: 1 # c\nm: {k: 1}\n",
        &[(
            &[],
            "{\"x\": .a} as $v | $v + {\"y\": 5, \"x\": .m}",
            "x:\n  k: 1\ny: 5\n",
        )],
    )
}
