//! #8413: jq's identity equality was lost in three places. jq's `jv_equal` answers `true` for two
//! handles on one value before it compares any contents, so an array holding NaN, unequal to
//! itself by content, equals itself through a shared handle.
//!
//! - **`unique`, `unique_by` and `group_by` on the path-mode interpreter.** That interpreter is
//!   the call machine's route, and the plain route's for a program holding a dynamic path target,
//!   such as a slice store with a computed `null` bound (`.[(null|.):2] = []`).
//!   It cut the sorted run into groups by the sort order, which never calls two NaN-holding
//!   values equal, so `[nan] as $t | [$t,$t] | unique` kept both.
//!   jq's `jv_group` cuts by `jv_equal`.
//! - **A slice of an array the reindex bridge wrote** (the plain route over a value, `[nan,1] |
//!   .[0:1]`) was a fresh copy of the range, so two slices naming one window were two values.
//!   It is now a window on the value's storage, as jq's `jv_array_slice` makes one.
//!   Two windows at different offsets stay apart, so #7459's recorded content comparison holds
//!   (`tests/jq_cli/i7459.rs`).
//! - **A slice of such a slice** (`.[0:2][0:1]`, #8425) was copied out of the first one's range
//!   by the fused slice-of-slice read. It is now a window at the composed offset, as jq's
//!   `jvp_array_slice` adds the offsets.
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

/// A slice store with a computed `null` bound anywhere in the program sends the plain route to
/// the path-mode interpreter, whose `unique` and `group_by` these rows reach.
#[test]
fn a_null_slice_bound_elsewhere_keeps_unique_identity_8413() -> Result<()> {
    let rows: &[Row<'_>] = &[
        (
            "[nan] as $t | ([1] | .[(null|.):2] = []) as $q | [$t,$t] | unique | length",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "[nan] as $t | ([1] | .[(null|.):2] = []) as $q | [$t,$t] | group_by(.) | length",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "[nan] as $t | [$t,$t] | unique | length, ([1] | .[1:(null|.)] |= .)",
            "",
            "1\n[1]\n",
            "",
            0,
        ),
        (
            "[nan] as $t | [$t,$t] | unique | length, ([1] | del(.[(null|.):2]))",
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

fn row<'a>(program: &'a str, out: &'a str) -> Row<'a> {
    (program, "", out, "", 0)
}

/// #8425: a slice of a slice of a value the program built is a window at the composed offset,
/// however the two are spelled; past 65,536 elements into the storage both copy.
#[test]
fn a_slice_of_a_slice_is_a_window_at_the_composed_offset_8425() -> Result<()> {
    let rows: &[Row<'_>] = &[
        row("[nan,1,2] | .[0:2][0:1] == .[0:2][0:1]", "true\n"),
        row("[nan,1,2] | .[0:2][0:1] == .[0:1]", "true\n"),
        row(
            "[1,nan,2] | (.[1:3] | .[0:1]) == (.[1:3] | .[0:1])",
            "true\n",
        ),
        row(
            "[1,nan,2] | [.[1:3][0:1], .[1:3][0:1]] | unique | length",
            "1\n",
        ),
        row("[nan,1,2] | .[0:2][0:1][0:1] == .[0:1]", "true\n"),
        row("[nan,1,2] | .[0:3][0:2] == .[0:2]", "true\n"),
        row("[nan,1,2] | .[0:2][0:1] as $a | .[0:1] == $a", "true\n"),
        row("[nan,1,2] | 0 as $i | .[$i:2][0:1] == .[0:1]", "true\n"),
        row("[nan,1,2] | 0 as $i | .[0:2][$i:1] == .[0:1]", "true\n"),
        // The composed offset reaches 65,536 only through the second slice: jq copies that one.
        row(
            "[range(65537) | nan] | .[65535:65537][1:2] == .[65536:65537]",
            "false\n",
        ),
        row(
            "[range(65537) | nan] | .[65535:65537][0:1] == .[65535:65536]",
            "true\n",
        ),
        // A first slice jq copies: each evaluation is its own array, and so is its slice.
        row(
            "[range(65540) | nan] | .[65536:][0:1] == .[65536:][0:1]",
            "false\n",
        ),
        row(
            "[range(65540) | nan] | 65536 as $i | .[$i:][0:1] == .[$i:][0:1]",
            "false\n",
        ),
        row(
            "{a:[nan,1,2]} | 0 as $i | .a[$i:2][0:1] == .a[0:1]",
            "true\n",
        ),
        // A slice of a copied slice sits at jq's offset on the copy, so a later slice reaching
        // 65,536 into the copy copies (`false`), and one below it is a view (`true`).
        row(
            "[range(140000)|nan] | .[65536:][1:] as $x | $x[65535:65536] == $x[65535:65536]",
            "false\n",
        ),
        row(
            "[range(140000)|nan] | [.[65536:][1:]] | .[0][65535:65536] == .[0][65535:65536]",
            "false\n",
        ),
        row(
            "[range(140000)|nan] | 65536 as $i | .[$i:][1:] as $x | $x[65535:65536] == $x[65535:65536]",
            "false\n",
        ),
        row(
            "[range(140000)|nan] | .[65536:][1:] as $x | $x[65534:65535] == $x[65534:65535]",
            "true\n",
        ),
        // The edge of the exact copy: a second range ending at 65,536 is copied alone, one
        // ending at 65,537 keeps offset 1, so 65,535 further on reaches 65,536 and copies.
        row(
            "[range(140000)|nan] | .[65536:][1:65537] as $x | $x[65535:65536] == $x[65535:65536]",
            "false\n",
        ),
        row(
            "[range(140000)|nan] | .[65536:][1:65536] as $x | $x[65534:65535] == $x[65534:65535]",
            "true\n",
        ),
        // A second range starting at 65,536 into the copy is a copy again, at offset 0.
        row(
            "[range(140000)|nan] | .[65536:][65536:] as $x | [$x[0:1]==$x[0:1], $x[1:2]==$x[1:2]]",
            "[true,true]\n",
        ),
        row(
            "[range(140000)|nan] | .[65535:][0:1] == .[65535:][0:1]",
            "true\n",
        ),
        row(
            "[range(140000)|nan] | .[65535:][1:] as $x | $x[65534:65535] == $x[65534:65535]",
            "true\n",
        ),
        row(
            "[range(140000)|nan] | .[65536:][0:] as $x | $x[65535:65536] == $x[65535:65536]",
            "true\n",
        ),
    ];
    check(rows)
}

/// A write after a slice was taken leaves the held slice where it was: the write copies the
/// storage (a second handle holds it), so the slice no longer names a window of the result.
#[test]
fn a_write_after_a_window_leaves_the_held_slice_apart_8413() -> Result<()> {
    let rows: &[Row<'_>] = &[
        row(
            "[nan,1] | .[0:1] as $s | (.[0] = 5) | [., $s, ($s == .[0:1])]",
            "[[5,1],[null],false]\n",
        ),
        row(
            "[nan,1] | .[0:1] as $s | (.[0:1] |= .) | $s == .[0:1]",
            "false\n",
        ),
        row(
            "[nan,1] | .[0:1] as $s | del(.[1]) | .[0:1] == $s",
            "false\n",
        ),
        row(
            "[nan] as $t | [$t, ($t|.[0] |= .)] | unique | length",
            "2\n",
        ),
    ];
    check(rows)
}

/// A window handed through a constructor, `first`, `limit`, a destructuring or a rebinding is
/// still the one window.
#[test]
fn a_window_through_a_constructor_or_binding_is_one_value_8413() -> Result<()> {
    let rows: &[Row<'_>] = &[
        row("[nan,1] | first([.[0:1], .[0:1]]) | .[0]==.[1]", "true\n"),
        row(
            "[nan,1] | [limit(1; [.[0:1], .[0:1]])] | .[0] | .[0]==.[1]",
            "true\n",
        ),
        row("[nan,1] | [[.[0:1], .[0:1]] | .[]] | .[0]==.[1]", "true\n"),
        row("[nan,1] | [.[0:1], .[0:1]] as [$x,$y] | $x==$y", "true\n"),
        row(
            "[nan,1] | . as $a | [.[0:1], ($a | .[0:1])] | .[0]==.[1]",
            "true\n",
        ),
        row("[nan] | [., .] | group_by(.) | length", "1\n"),
        row("[nan] | [., .] | unique | length", "1\n"),
    ];
    check(rows)
}

/// Past 65,536 elements into the storage jq copies the first slice of a slice, and the answer
/// holds the second slice's elements alone, or the copy up to the second slice's end where that
/// slice starts past 0 and ends past 65,536 (#8425's review): when it was a window on the copied
/// tail, a loop of `.[$i:][:2]` over 72,000 elements kept every tail alive and peaked at 732 MB
/// (jq 1.7.1, which keeps them too: 383 MB). The size bounds what a regression can take.
#[cfg(unix)]
#[test]
fn a_loop_of_slices_past_the_copy_offset_keeps_no_tail_alive_8425() -> Result<()> {
    for program in [
        "[range(72000)] | [range(72000) as $i | .[$i:][:2]] | length",
        "[range(72000)] | [range(72000) as $i | .[$i:] | .[:2]] | length",
        "[range(72000)] | [range(72000) as $i | .[$i:][1:3]] | length",
    ] {
        let (stderr, code, peak) = super::i8381::run_peak(program, 8 << 30)?;
        assert_eq!((code, stderr.as_str()), (0, ""), "{program}");
        assert!(
            peak < 200 << 20,
            "{program}: peaked at {} MB, a tail kept behind each answer",
            peak >> 20
        );
    }
    check(&[
        row(
            "[range(72000)] | [range(72000) as $i | .[$i:][:2]] | .[65535:65538]",
            "[[65535,65536],[65536,65537],[65537,65538]]\n",
        ),
        row(
            "[range(72000)] | [range(72000) as $i | .[$i:][:2]] | length",
            "72000\n",
        ),
    ])
}
