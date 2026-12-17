//! #9039: a variable bound to a node after a write is matched to its slot, as one bound before
//! the filter's first write was (#9009): `.c = 5 | .c2 as $x | .c = $x` makes `c` an alias of
//! `b` again, so `.c.d = 9` writes `b` and every alias of it. Every expected output was captured
//! from yq v4.53.3.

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
fn test_9039_a_variable_bound_after_a_write_relinks_its_alias() -> Result<()> {
    check(
        &[],
        &[
            (
                ".c = 5 | .c2 as $x | .c = $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".c = 5 | .c2 as $x | .c = $x",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".c = 5 | .c2 as $x | .x = $x | .x.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: 5 # cc\nc2: *b\nx: *b\n",
            ),
            (
                ".c.e = 3 | .c2 as $x | .c = $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 3\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".c = {\"d\": 1, \"e\": 2} | .c2 as $x | .c = $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".c2 = 7 | .c2 as $x | .c = $x | .c.d = 9",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: 7 # cc\nc2: 7\n",
            ),
            (
                ".c2 as $x | .c = $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".b as $x | .c = $x | .c.d = 9",
                "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n",
            ),
            (
                ".b as $x | .c2 = $x | .b.e = 7",
                "b: &b\n  d: 1 # dc\n  e: 7\nc: *b # cc\nc2:\n  d: 1 # dc\n  e: 2\n",
            ),
        ],
    )
}

/// The values, where the output still prints the relinked alias as a copy (#9039 remainder).
#[test]
fn test_9039_a_write_through_a_relinked_alias_reaches_the_anchor() -> Result<()> {
    check(
        &["-o", "json", "-I0"],
        &[
            (
                ".c = 5 | .c2 as $x | .c |= $x | .c.d = 9",
                "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2}}\n",
            ),
            (
                ".c = 5 | .c2 as $x | .c = $x | .c2.d = 9",
                "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2}}\n",
            ),
            (
                ".c = 5 | .c2 as $x | .c = $x | .c2 = 1 | .c.e = 4",
                "{\"b\":{\"d\":1,\"e\":4},\"c\":{\"d\":1,\"e\":4},\"c2\":1}\n",
            ),
            (
                ".c = 5 | .b as $x | .c = $x | .c.d = 9",
                "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2}}\n",
            ),
        ],
    )
}

/// A slot that is a sequence item (#9039).
#[test]
fn test_9039_a_sequence_item_bound_after_a_write_relinks_its_alias() -> Result<()> {
    let (out, code) = run_yq_stdin(
        ".x = 1 | .s[1] as $v | .s[2] = $v | .s[2].d = 9",
        "b: &b\n  d: 1\ns:\n  - *b\n  - *b\n  - 3\n",
        &[],
    )?;
    assert_eq!(code, 0);
    assert_eq!(out, "b: &b\n  d: 9\ns:\n  - *b\n  - *b\n  - *b\nx: 1\n");
    Ok(())
}
