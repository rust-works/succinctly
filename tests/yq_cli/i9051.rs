//! #9051: a variable bound before another write keeps the alias link its node had at the binding,
//! as yq's variable holds the node itself: `.c2 as $x | .c = 5 | .c = $x` makes `c` an alias of
//! `b` again, and a variable bound to a node that is no alias writes a copy. Every expected output
//! was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";

fn check(args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, args)?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9051_a_variable_bound_before_a_write_keeps_its_alias_link() -> Result<()> {
    check(
        &[],
        &[
            (
                ".c2 as $x | .x = 5 | .c = $x | .b.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\n",
            ),
            (
                ".c2 as $x | .c = 5 | .c = $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".c2 as $x | .c = 5 | .y = $x | .y.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: 5 # cc\nc2: *b\ny: *b\n",
            ),
            (
                ".c2 as $x | .c = 5 | .c |= $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".b.d as $x | .x = 1 | .c.d = $x | .b.d = 4",
                "b: &b\n  d: 4 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 1\n",
            ),
        ],
    )
}

/// The values, where the output still prints the relinked or copied position differently.
#[test]
fn test_9051_a_variable_bound_before_a_write_writes_the_right_positions() -> Result<()> {
    check(
        &["-o", "json", "-I0"],
        &[
            (
                ".c.d as $x | .c = 5 | .y = $x | .b.d = 9",
                "{\"b\":{\"d\":9,\"e\":2},\"c\":5,\"c2\":{\"d\":9,\"e\":2},\"y\":1}\n",
            ),
            (
                ".c2 as $x | del(.c) | .z = $x | .z.d = 9",
                "{\"b\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"z\":{\"d\":9,\"e\":2}}\n",
            ),
        ],
    )
}

/// A `del` that shifts a sequence moves another anchor of an equal value into the position the
/// binding's anchor had: the link follows the anchor, not the position.
#[test]
fn test_9051_the_link_follows_its_anchor_across_a_shifting_del() -> Result<()> {
    for &(filter, want) in &[
        (
            ".yb as $v | del(.x[0]) | .z = $v | .x[1].p = 9",
            "{\"x\":[{\"p\":1},{\"p\":9}],\"yb\":{\"p\":1},\"yc\":{\"p\":9},\"z\":{\"p\":1}}\n",
        ),
        (
            ".yb as $v | del(.x[0]) | .z = $v | .x[0].p = 9",
            "{\"x\":[{\"p\":9},{\"p\":1}],\"yb\":{\"p\":9},\"yc\":{\"p\":1},\"z\":{\"p\":9}}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(
            filter,
            "x:\n  - p: 0\n  - &b\n    p: 1\n  - &c\n    p: 1\nyb: *b\nyc: *c\n",
            &["-o", "json", "-I0"],
        )?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}
