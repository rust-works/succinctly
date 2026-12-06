//! #8413: jq's identity equality was lost in three places. jq's `jv_equal` answers `true` for two
//! handles on one value before it compares any contents, so an array holding NaN, unequal to
//! itself by content, equals itself through a shared handle.
//!
//! - **`unique`, `unique_by` and `group_by` on the path-mode interpreter.** That interpreter is
//!   the call machine's route, and the plain route's for a program holding a dynamic path target,
//!   such as a slice store with a `null` bound (`.[null:2] = []`, a computed-bound slice).
//!   It cut the sorted run into groups by the sort order, which never calls two NaN-holding
//!   values equal, so `[nan] as $t | [$t,$t] | unique` kept both.
//!   jq's `jv_group` cuts by `jv_equal`.
//! - **A slice of an array the reindex bridge wrote** (the plain route over a value, `[nan,1] |
//!   .[0:1]`) was a fresh copy of the range, so two slices naming one window were two values.
//!   It is now a window on the value's storage, as jq's `jv_array_slice` makes one.
//!   Two windows at different offsets stay apart, so #7459's recorded content comparison holds
//!   (`tests/jq_cli/i7459.rs`).
//!
//! Each row runs on the call machine, on the plain route and on the shipped evaluators
//! ([`check`]). Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64).

use anyhow::Result;

use super::i8310::{check, Row};

/// The three rows of the issue, with `group_by`, `unique_by` and an object around the NaN.
#[test]
fn unique_and_group_by_see_one_value_through_two_handles_8413() -> Result<()> {
    let rows: &[Row<'_>] = &[
        ("[nan] as $t | [$t,$t] | unique", "", "[[null]]\n", "", 0),
        (
            "[nan] as $t | [$t,$t] | group_by(.)",
            "",
            "[[[null],[null]]]\n",
            "",
            0,
        ),
        // A second allocation holding NaN is a group of its own.
        (
            "[nan] as $t | [$t,$t,[nan]] | group_by(.) | map(length)",
            "",
            "[2,1]\n",
            "",
            0,
        ),
        (
            "[nan] as $t | [$t,$t] | unique_by(.) | length",
            "",
            "1\n",
            "",
            0,
        ),
        // Two objects equal field by field, each field one handle.
        (
            "[nan] as $t | {a:$t} as $o | [$o,$o,{a:$t}] | unique | length",
            "",
            "1\n",
            "",
            0,
        ),
    ];
    check(rows)
}

/// A slice store with a `null` bound anywhere in the program sends the plain route to the
/// path-mode interpreter, whose `unique` and `group_by` these rows reach.
#[test]
fn a_null_slice_bound_elsewhere_keeps_unique_identity_8413() -> Result<()> {
    let rows: &[Row<'_>] = &[
        (
            "[nan] as $t | ([1] | .[null:2] = []) as $q | [$t,$t] | unique | length",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "[nan] as $t | ([1] | .[null:2] = []) as $q | [$t,$t] | group_by(.) | length",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "[nan] as $t | [$t,$t] | unique | length, ([1] | .[1:null] |= .)",
            "",
            "1\n[1]\n",
            "",
            0,
        ),
        (
            "[nan] as $t | [$t,$t] | unique | length, ([1] | del(.[null:2]))",
            "",
            "1\n[]\n",
            "",
            0,
        ),
    ];
    check(rows)
}

/// Two slices naming one window of one array are one value; a whole-range slice is the array.
#[test]
fn two_slices_of_one_window_are_one_value_8413() -> Result<()> {
    let rows: &[Row<'_>] = &[
        (
            "[nan,1] as $a | $a | .[0:1] == $a[0:1]",
            "",
            "true\n",
            "",
            0,
        ),
        ("[nan,1] | .[0:1] == .[0:1]", "", "true\n", "", 0),
        ("[nan,1] | .[0:1] != .[0:1]", "", "false\n", "", 0),
        ("[[nan],1] | .[0:1] == .[0:1]", "", "true\n", "", 0),
        ("[nan,1] | .[0:2] == .", "", "true\n", "", 0),
        (
            "[nan,1] | [.[0:1], .[0:1]] | unique | length",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "[nan,1] | [.[0:1], .[0:1]] | group_by(.) | length",
            "",
            "1\n",
            "",
            0,
        ),
        // #8420's rows: a slice inside a pipe operand of a constructor is answered by the bridge,
        // whose slice is the window too.
        (
            "[nan,1] | [.[0:1], (. | .[0:1])] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | [(. | .[0:1]), (.[0:1] | .)] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        // Past 65,536 elements into the storage jq copies the range, so the two are equal only
        // by content, as they are here.
        (
            "[nan] + [range(70000)] | .[65536:65537] == .[65536:65537]",
            "",
            "true\n",
            "",
            0,
        ),
    ];
    check(rows)
}
