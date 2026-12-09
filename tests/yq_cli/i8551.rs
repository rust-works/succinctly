//! #8551: yq removes a sequence slot per *mention*, not per distinct slot. `del(.a[0], .a[0])`
//! removes the first two elements, because yq deletes each matched node at the index its key
//! holds: a live node's key is its current index, and a node already removed keeps the index it
//! had when it went. `succinctly yq` already removed the same values, but the write
//! reconciliation read the mentions as a set, predicted fewer removals than happened, and fell
//! back to matching elements by position: the survivors took the comments of the slots they moved
//! into.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const FLAT: &str = "a:\n  - 1 # c1\n  - 2 # c2\n  - 3 # c3\n  - 4 # c4\nb: 5\n";
const SIX: &str = "a:\n  - 1 # c1\n  - 2 # c2\n  - 3 # c3\n  - 4 # c4\n  - 5 # c5\n  - 6 # c6\n";
const EIGHT: &str = "a:\n  - 1 # c1\n  - 2 # c2\n  - 3 # c3\n  - 4 # c4\n  - 5 # c5\n  - 6 # c6\n  - 7 # c7\n  - 8 # c8\n";
const NESTED: &str = "a:\n  - [1, 2] # c0\n  - [3, 4] # c1\n  - [5, 6] # c2\nb: 3\n";

fn assert_rows(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "`{filter}`");
    }
    Ok(())
}

/// The issue's rows, and the ones that tell a mention that names a removed node from one that
/// names a live one.
#[test]
fn a_slot_named_twice_removes_a_slot_per_mention_8551() -> Result<()> {
    assert_rows(
        FLAT,
        &[
            ("del(.a[0], .a[0])", "a:\n  - 3 # c3\n  - 4 # c4\nb: 5\n"),
            ("del(.a[1], .a[1])", "a:\n  - 1 # c1\n  - 4 # c4\nb: 5\n"),
            // `.a[-4]` is the slot `.a[0]` names.
            ("del(.a[0], .a[-4])", "a:\n  - 3 # c3\n  - 4 # c4\nb: 5\n"),
            ("del(.a[0], .a[0], .a[2])", "a:\n  - 4 # c4\nb: 5\n"),
            ("del(.a[1], .a[1], .a[0])", "a:\n  - 4 # c4\nb: 5\n"),
            // A mention past the end removes nothing.
            (
                "del(.a[3], .a[3], .a[3])",
                "a:\n  - 1 # c1\n  - 2 # c2\n  - 3 # c3\nb: 5\n",
            ),
        ],
    )
}

/// yq deletes the nodes it matched last mention first, so the order the repeats are written in
/// decides which slots go.
#[test]
fn the_mentions_are_applied_last_first_8551() -> Result<()> {
    assert_rows(
        SIX,
        &[
            (
                "del(.a[1], .a[0], .a[1], .a[1])",
                "a:\n  - 4 # c4\n  - 6 # c6\n",
            ),
            (
                "del(.a[1], .a[1], .a[0], .a[1])",
                "a:\n  - 3 # c3\n  - 6 # c6\n",
            ),
            ("del(.a[3], .a[1], .a[2], .a[0], .a[1])", "a:\n  - 6 # c6\n"),
        ],
    )
}

/// Distinct slots are the set they name, in whatever order they are written.
#[test]
fn distinct_slots_are_still_a_set_8551() -> Result<()> {
    assert_rows(
        FLAT,
        &[
            ("del(.a[2], .a[0])", "a:\n  - 2 # c2\n  - 4 # c4\nb: 5\n"),
            ("del(.a[0], .a[2])", "a:\n  - 2 # c2\n  - 4 # c4\nb: 5\n"),
        ],
    )
}

/// A write or a `del` in a later stage reads the sequence the repeated mention left.
#[test]
fn a_later_stage_reads_what_a_repeated_mention_left_8551() -> Result<()> {
    assert_rows(
        FLAT,
        &[
            (
                "del(.a[0], .a[0]) | .a[0] = 9",
                "a:\n  - 9 # c3\n  - 4 # c4\nb: 5\n",
            ),
            ("del(.a[0], .a[0]) | del(.a[0])", "a:\n  - 4 # c4\nb: 5\n"),
            ("del(.a[1]) | del(.a[0], .a[0])", "a:\n  - 4 # c4\nb: 5\n"),
        ],
    )
}

/// The same inside a sequence of sequences, and next to a path that goes through a removed node.
#[test]
fn a_repeated_mention_nested_in_a_sequence_8551() -> Result<()> {
    assert_rows(
        NESTED,
        &[
            (
                "del(.a[1][0], .a[1][0])",
                "a:\n  - [1, 2] # c0\n  - [] # c1\n  - [5, 6] # c2\nb: 3\n",
            ),
            ("del(.a[0], .a[0], .a[1][0])", "a:\n  - [5, 6] # c2\nb: 3\n"),
            (
                "del(.a[0], .a[0]) | .a[0][0] = 9",
                "a:\n  - [9, 6] # c2\nb: 3\n",
            ),
        ],
    )
}

/// A repeat in a later stage names slots of the array the earlier stage left, so each mention is
/// carried back to a different pristine slot, and a repeat in both stages does that for both.
#[test]
fn a_repeated_mention_after_an_earlier_stage_8551() -> Result<()> {
    assert_rows(
        EIGHT,
        &[
            (
                "del(.a[2]) | del(.a[0], .a[1], .a[1])",
                "a:\n  - 5 # c5\n  - 6 # c6\n  - 7 # c7\n  - 8 # c8\n",
            ),
            (
                "del(.a[3]) | del(.a[0], .a[2], .a[2])",
                "a:\n  - 2 # c2\n  - 6 # c6\n  - 7 # c7\n  - 8 # c8\n",
            ),
            (
                "del(.a[2], .a[0], .a[2]) | del(.a[0], .a[0])",
                "a:\n  - 6 # c6\n  - 7 # c7\n  - 8 # c8\n",
            ),
        ],
    )
}
