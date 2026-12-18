//! #9095: after an earlier write, a variable bound to an alias and written over another alias of the
//! same anchor stays an alias and takes the source's line comment where it has one, as yq copies
//! the node. A new position, or one an earlier write took out of the group, is linked as #9051
//! relinks it. Every expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const DOC2: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # c2c\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9095_an_alias_copied_through_a_variable_after_a_write_takes_its_comment() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".x = 5 | .c as $v | .c2 = $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .x = 6",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 6\n",
            ),
        ],
    )?;
    check(
        DOC2,
        &[
            (
                ".x = 5 | .c as $v | .c2 = $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c2 as $v | .c = $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # c2c\nc2: *b # c2c\nx: 5\n",
            ),
        ],
    )
}

/// Rows the fix has to leave as they are, among them the three #9051 recorded against relinking
/// every variable after a write.
#[test]
fn test_9095_rows_that_already_matched_still_match() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".x = 5 | .c2 as $v | .c = $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .y = $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\ny: *b # cc\n",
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
        ],
    )
}
