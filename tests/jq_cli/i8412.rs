//! #8412: `del(f1, f2)` and `(f1, f2) |= empty` with a path through an array key (`.[$v]` with
//! `$v` an array, jq's subarray search) answered in the order the paths came, where jq answers in
//! `delpaths`' order: it sorts the paths and groups them into runs by key, so a path ending at the
//! key comes first and deletes it wholesale, and the longer path through the same key is never
//! walked. jq then refuses the key with the delete wording, `Cannot delete array element of
//! array`; succinctly refused the longer path first, with the update wording.
//!
//! `del` now deletes a match set holding such a path as `delpaths` does, and `|= empty` queues the
//! paths below such a key as it queues any other, for the `delpaths` at its end. A filter that
//! writes still meets the key at once.
//!
//! Where a NaN inside the key makes jq's sort put the longer path first, jq 1.7.1 aborts
//! (`Assertion failed ... delpaths_sorted`, exit 134); these routes now give #8385's catchable
//! refusal there, as `delpaths` does (`docs/compliance/jq/limitations.md`).
//!
//! Every row runs through `i8310::check`: on the call machine (a recursive `def` in front), with
//! every document read through its index (a row with an input), on the plain CLI route, and on
//! the shipped evaluators. Every expected answer but the NaN rows' was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64).

use anyhow::Result;

use super::i8310::check;

const DELETE: &str = "\"Cannot delete array element of array\"\n";
const UPDATE: &str = "\"Cannot update field at array index of array\"\n";

/// The issue's rows, both orders of each, and the shapes around them.
#[test]
fn a_path_ending_at_an_array_key_deletes_it_before_a_longer_one_8412() -> Result<()> {
    check(&[
        // The issue's rows.
        (
            "[1] as $v | [[1]] | try ((.[$v], .[$v][0]) |= empty) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[1] as $v | [[1]] | try del(.[$v][0], .[$v]) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        // The other order of each.
        (
            "[1] as $v | [[1]] | try ((.[$v][0], .[$v]) |= empty) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[1] as $v | [[1]] | try del(.[$v], .[$v][0]) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        // Uncaught.
        (
            "[1] as $v | [[1]] | del(.[$v][0], .[$v])",
            "",
            "",
            "jq: error (at <unknown>): Cannot delete array element of array\n",
            5,
        ),
        // An input, keys written as literals.
        (
            "try del(.[[1]][0], .[[1]]) catch .",
            "[[1],[2]]",
            DELETE,
            "",
            0,
        ),
        (
            "try ((.a[[1]][0], .a[[1]]) |= empty) catch .",
            r#"{"a":[[1]]}"#,
            DELETE,
            "",
            0,
        ),
        // No shorter path ends at the key: its run walks in and is refused with the update
        // wording, after the shorter key `[1]` that sorts first.
        (
            "[1] as $v | [1,2,1,2] | try del(.[[2]][0], .[$v]) catch .",
            "",
            UPDATE,
            "",
            0,
        ),
        (
            "[1] as $v | [[1],1] | try ((.[$v][0], .[1]) |= empty) catch .",
            "",
            UPDATE,
            "",
            0,
        ),
        // A run that sorts first raises first.
        (
            r#"[1] as $v | {"a":[1,[1]], "b":"s"} | try del(.a[$v][0], .b[0], .a[$v]) catch ."#,
            "",
            "\"Cannot index string with number\"\n",
            "",
            0,
        ),
        // A filter that writes meets the key at once.
        (
            "[1] as $v | [[1]] | try ((.[$v][0], .[$v]) |= 5) catch .",
            "",
            UPDATE,
            "",
            0,
        ),
        // A path through the key that names nothing deletes nothing.
        (
            "[1] as $v | [[1],2] | del(.[$v][], .[0])",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "[1] as $v | [[1],2] | ((.[$v][], .[0]) |= empty)",
            "",
            "[2]\n",
            "",
            0,
        ),
    ])
}

/// The longer path written first through one container holding a NaN: jq 1.7.1 aborts, and
/// `del` and `|= empty` now raise the catchable refusal `delpaths` raises there (#8385). Written
/// the other way round, jq answers, and so does this.
#[test]
fn a_nan_key_reached_by_the_longer_path_first_is_refused_as_delpaths_refuses_it_8412() -> Result<()>
{
    const ENDS: &str =
        "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n";
    check(&[
        (
            "[nan] as $v | [[1]] | try del(.[$v][0], .[$v]) catch .",
            "",
            ENDS,
            "",
            0,
        ),
        (
            "[nan] as $v | [[1]] | try ((.[$v][0], .[$v]) |= empty) catch .",
            "",
            ENDS,
            "",
            0,
        ),
        (
            "[nan] as $v | [[1]] | try del(.[$v], .[$v][0]) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[nan] as $v | [[1]] | try ((.[$v], .[$v][0]) |= empty) catch .",
            "",
            DELETE,
            "",
            0,
        ),
    ])
}

/// The issue's rows behind code that tracks paths (`[paths] as $p | `), which jq answers alike.
#[test]
fn the_rows_answer_alike_behind_a_path_tracking_prefix_8412() -> Result<()> {
    check(&[
        (
            "[paths] as $p | [1] as $v | [[1]] | try ((.[$v], .[$v][0]) |= empty) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[paths] as $p | [1] as $v | [[1]] | try del(.[$v][0], .[$v]) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[paths] as $p | try del(.[[1]][0], .[[1]]) catch .",
            "[[1],[2]]",
            DELETE,
            "",
            0,
        ),
    ])
}

/// The shapes #8435's review asked for, each answer captured from `/usr/bin/jq` 1.7.1: the `|=
/// empty` route on a document, an update through the key, a `null` or absent parent, a negative
/// index past the start, `?`, a collector and `//` around the whole, and a key under `.[0].a`.
#[test]
fn the_array_key_route_answers_around_its_neighbours_as_jq_does_8412() -> Result<()> {
    check(&[
        // Through `|= empty` on a document, keys written as literals or bound.
        (
            "try ((.[[1]][0], .[[1]]) |= empty) catch .",
            "[[1]]",
            DELETE,
            "",
            0,
        ),
        (
            "try ((.[[1]], .[[1]][0]) |= empty) catch .",
            "[[1],2]",
            DELETE,
            "",
            0,
        ),
        (
            "[1] as $v | (.[$v][], .[0]) |= empty",
            "[[1],2]",
            "[2]\n",
            "",
            0,
        ),
        (
            "[1] as $v | try ((.a[$v][0], .a[$v]) |= empty) catch .",
            r#"{"a":[1,[1]]}"#,
            DELETE,
            "",
            0,
        ),
        (
            "[1] as $v | try ((.[$v][0], .[1]) |= empty) catch .",
            "[[1],1]",
            UPDATE,
            "",
            0,
        ),
        (
            "[1] as $v | ((.[$v][0], .[$v]) |= empty)",
            "[[1],1]",
            "",
            "jq: error (at <stdin>:0): Cannot delete array element of array\n",
            5,
        ),
        // `.[$v][] |= select(...)`: a key that names nothing writes nothing, and one that names an
        // element meets its update at once.
        (
            "[1] as $v | [[1],2] | try (.[$v][] |= select(. == 1)) catch .",
            "",
            "[[1],2]\n",
            "",
            0,
        ),
        (
            "[1] as $v | try (.[$v][] |= select(. == 1)) catch .",
            "[[1],2]",
            "[[1],2]\n",
            "",
            0,
        ),
        (
            "[1] as $v | [[1],1] | try (.[$v][] |= select(. == 2)) catch .",
            "",
            UPDATE,
            "",
            0,
        ),
        (
            "[1] as $v | [1,[1]] | try (.[$v][] |= select(. == 1)) catch .",
            "",
            UPDATE,
            "",
            0,
        ),
        // A `null` or absent parent refuses the key, whichever path comes first.
        (
            "[1] as $v | null | del(.[$v][0], .[$v])",
            "",
            "",
            "jq: error (at <unknown>): Cannot index null with array\n",
            5,
        ),
        (
            "[1] as $v | null | try del(.[$v], .[$v][0]) catch .",
            "",
            "\"Cannot index null with array\"\n",
            "",
            0,
        ),
        (
            "[1] as $v | {} | del(.a[$v][0], .a[$v])",
            "",
            "",
            "jq: error (at <unknown>): Cannot index null with array\n",
            5,
        ),
        (
            r#"[1] as $v | {"a":null} | ((.a[$v][0], .a[$v]) |= empty)"#,
            "",
            "",
            "jq: error (at <unknown>): Cannot index null with array\n",
            5,
        ),
        (
            "[1] as $v | null | try ((.[$v], .[$v][0]) |= empty) catch .",
            "",
            "\"Cannot index null with array\"\n",
            "",
            0,
        ),
        (
            "[1] as $v | try del(.a[$v][0], .a[$v]) catch .",
            r#"{"a":null}"#,
            "\"Cannot index null with array\"\n",
            "",
            0,
        ),
        // A negative index past the start sorts before the key and deletes nothing; the key then
        // raises.
        (
            "[1] as $v | [[1]] | try del(.[-9], .[$v]) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[1] as $v | [[1]] | try del(.[$v], .[-9]) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        (
            "[1] as $v | [[1]] | try ((.[-9], .[$v]) |= empty) catch .",
            "",
            DELETE,
            "",
            0,
        ),
        // `?` suppresses the error, in a collector too, and `//`, which catches no error, does not.
        ("[1] as $v | [[1]] | del(.[$v][0], .[$v])?", "", "", "", 0),
        (
            "[1] as $v | [[1]] | [del(.[$v][0], .[$v])?]",
            "",
            "[]\n",
            "",
            0,
        ),
        (
            r#"[1] as $v | [[1]] | del(.[$v][0], .[$v]) // "alt""#,
            "",
            "",
            "jq: error (at <unknown>): Cannot delete array element of array\n",
            5,
        ),
        (
            "[1] as $v | [[1]] | ((.[$v][0], .[$v]) |= empty)?",
            "",
            "",
            "",
            0,
        ),
        (
            "[1] as $v | [[1]] | [((.[$v][0], .[$v]) |= empty)?]",
            "",
            "[]\n",
            "",
            0,
        ),
        (
            r#"[1] as $v | [[1]] | ((.[$v][0], .[$v]) |= empty) // "alt""#,
            "",
            "",
            "jq: error (at <unknown>): Cannot delete array element of array\n",
            5,
        ),
        (
            "[1] as $v | [[1]] | [del(.[$v][0], .[$v])?, 7]",
            "",
            "[7]\n",
            "",
            0,
        ),
        // Nested under an index and a field.
        (
            r#"[1] as $v | [{"a":[[1],2]}] | try del(.[0].a[$v][0], .[0].a[$v]) catch ."#,
            "",
            DELETE,
            "",
            0,
        ),
        (
            r#"[1] as $v | [{"a":[[1],2]}] | try ((.[0].a[$v], .[0].a[$v][0]) |= empty) catch ."#,
            "",
            DELETE,
            "",
            0,
        ),
        (
            "try del(.[0].a[[1]][0], .[0].a[[1]]) catch .",
            r#"[{"a":[[1],2]}]"#,
            DELETE,
            "",
            0,
        ),
        (
            r#"[1] as $v | [{"a":[1,[1]]}] | del(.[0].a[$v][], .[0].a[0])"#,
            "",
            "",
            "jq: error (at <unknown>): Cannot update field at array index of array\n",
            5,
        ),
        (
            r#"[1] as $v | [{"a":[1,[1]]}] | try del(.[0].a[$v][0], .[0].a[$v]) catch ."#,
            "",
            DELETE,
            "",
            0,
        ),
    ])
}
