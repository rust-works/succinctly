//! #6674: a reorder or selection of the entry list between `to_entries` and `from_entries` keeps
//! each entry's own node, so its scalar spelling and comments come with it.
//!
//! Expected outputs are yq v4.53.3's on the same input and filter.

use crate::run_yq_stdin;

const SPELLED: &str = "a: ~\nb: 5\nc: True\nd:\n";

fn check(input: &str, op: &str, want: &str) {
    let filter = format!("to_entries | {op} | from_entries");
    let (out, code) = run_yq_stdin(&filter, input, &[]).expect("yq runs");
    assert_eq!(code, 0, "{filter}: {out}");
    assert_eq!(out, want, "{filter}");
}

#[test]
fn spellings_follow_their_entries_6674() {
    check(SPELLED, "reverse", "d:\nc: True\nb: 5\na: ~\n");
    check(SPELLED, "sort_by(.key)", "a: ~\nb: 5\nc: True\nd:\n");
    check(SPELLED, "del(.[1])", "a: ~\nc: True\nd:\n");
    check(SPELLED, "del(.[0], .[2])", "b: 5\nd:\n");
    check(SPELLED, ".[1:]", "b: 5\nc: True\nd:\n");
    check(SPELLED, "reverse | .[1:]", "c: True\nb: 5\na: ~\n");
}

#[test]
fn a_repeated_key_keeps_each_entry_with_its_own_spelling_6674() {
    let input = "a: ~\na: 5\na: True\n";
    check(input, "reverse", "a: True\na: 5\na: ~\n");
    check(input, "del(.[0])", "a: 5\na: True\n");
}

/// `reverse`, `sort_by` and `del` edit the list in place, so the head comment stays; a slice
/// answers a new list.
#[test]
fn the_head_comment_stays_with_an_in_place_edit_6674() {
    let input = "# top\na: ~\nb: Null\n";
    check(input, "reverse", "# top\nb: Null\na: ~\n");
    check(input, "del(.[0])", "# top\nb: Null\n");
    check(input, ".[1:]", "b: Null\n");
}

/// Entries equal by value keep their own nodes: the one left is the one that was not dropped.
#[test]
fn equal_entries_of_a_repeated_key_keep_their_own_spelling_6674() {
    let input = "a: ~\na: null\n";
    check(input, "del(.[0])", "a: null\n");
    check(input, "del(.[1])", "a: ~\n");
    check(input, "del(.[-1])", "a: ~\n");
    check(input, ".[1:]", "a: null\n");
    check(input, "reverse", "a: null\na: ~\n");
    check(input, "sort_by(.key)", "a: ~\na: null\n");
}
