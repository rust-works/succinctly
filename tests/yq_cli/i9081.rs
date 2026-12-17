//! #9081: after an earlier write, a variable bound to a node that is no alias (an anchor, or a
//! plain node) still writes a copy of it: the copy takes the node's comments, and an alias position
//! it replaces prints expanded. A variable bound to an alias keeps printing the alias (#9051).
//! Every expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9081_a_variable_bound_to_a_node_that_is_no_alias_is_copied_after_a_write() -> Result<()> {
    check(&[
        (
            ".x = 5 | .b as $x | .c = $x",
            "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n",
        ),
        (
            ".b as $x | .x = 5 | .c = $x",
            "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n",
        ),
        (
            ".x = 5 | .b as $x | .c = $x | .x = 6",
            "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 6 # cc\n",
        ),
        (
            ".x = 5 | .b.d as $v | .c = $v",
            "b: &b\n  d: 1 # dc\n  e: 2\nc: 1 # dc\nc2: *b\nx: 5\n",
        ),
        (
            ".c = 5 | .c as $x | .c2 = $x",
            "b: &b\n  d: 1 # dc\n  e: 2\nc: 5 # cc\nc2: 5 # cc\n",
        ),
    ])
}

#[test]
fn test_9081_a_variable_bound_to_an_alias_still_prints_the_alias_after_a_write() -> Result<()> {
    check(&[
        (
            ".x = 5 | .c2 as $x | .c = $x",
            "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\n",
        ),
        (
            ".c = 5 | .c2 as $x | .c = $x | .c.d = 9",
            "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
        ),
        (
            ".c = {\"d\": 1, \"e\": 2} | .c2 as $x | .c = $x | .c.d = 9",
            "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
        ),
        (
            ".c = 5 | .c2 as $x | .x = $x | .x.d = 9",
            "b: &b\n  d: 9 # dc\n  e: 2\nc: 5 # cc\nc2: *b\nx: *b\n",
        ),
    ])
}
