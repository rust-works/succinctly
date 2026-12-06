//! #8420: a slice inside a pipe operand of a constructor (`[.[0:1], (. | .[0:1])]`) was a copy on
//! `succinctly jq`'s default route. #8398 gave a bare slice operand an owned door, a window on the
//! input's storage, but a pipe operand went to the static-read door, which declined on its slice
//! stage, so the whole construction bridged and its slices shared nothing with the input. jq reads
//! both operands as views on one storage with the same offset and length, and `jv_equal` finds two
//! such views identical before it compares `nan` with `nan`, so `.[0] == .[1]` was `true` in jq 1.7.1
//! and `false` here. The construct door now reads a pipe operand stage by stage: a slice stage as
//! the lone `.[a:b]` stage is read, a run of static `.name` / `.[n]` steps as before.
//!
//! The rows run on every route [`super::i8310::check`] does. Every expected answer was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with the same program.

use anyhow::Result;

use super::i8310::check;

/// The issue's rows and their spellings: a slice behind identity stages on either side, nested
/// parentheses, an object constructor, `?`, an open bound, a slice of a slice, which jq reads as a
/// view on the same storage at the same offset, a slice read back out of a constructor, and a slice
/// of a bound array.
#[test]
fn a_slice_in_a_pipe_operand_is_the_same_view_as_jq_reads_it_8420() -> Result<()> {
    let rows: Vec<(&str, &str, &str, &str, i32)> = [
        "[nan,1] | [.[0:1], (. | .[0:1])] | .[0] == .[1]",
        "[nan,1] | [(. | .[0:1]), (.[0:1] | .)] | .[0] == .[1]",
        "[nan,1] | [.[0:1], (. | . | .[0:1] | .)] | .[0] == .[1]",
        "[nan,1] | {a: .[0:1], b: (. | .[0:1])} | .a == .b",
        "[nan,1] | [.[0:1], ((.) | (.[0:1]))] | .[0] == .[1]",
        "[nan,1] | [.[0:1], (. | .[0:1]?)] | .[0] == .[1]",
        "[nan,1] | [.[0:1], (. | .[:1])] | .[0] == .[1]",
        "[nan,1] | [(. | .[0:1]), (. | .[0:1])] | .[0] == .[1]",
        "[nan,1,2] | [.[0:1], (.[0:2] | .[0:1])] | .[0] == .[1]",
        "[1,nan,2] | [.[1:2], (.[1:] | .[0:1])] | .[0] == .[1]",
        "[nan,1] | [.[0:1], (.[0:1] | .[0:1])] | .[0] == .[1]",
        "[nan,1] | [.[0:1], [.[0:1]][0]] | .[0] == .[1]",
        "[nan,1] as $a | $a | [(. | .[0:1])] | .[0] == ($a | .[0:1])",
    ]
    .into_iter()
    .map(|program| (program, "", "true\n", "", 0))
    .collect();
    check(&rows)
}

/// The values a pipe operand with a slice stage builds, on every kind of input: an array, a
/// string, `null`, a slice followed by static reads and reads followed by a slice, and the
/// refusals, which stay the evaluator's.
#[test]
fn a_pipe_operand_with_a_slice_reads_as_jq_reads_it_8420() -> Result<()> {
    check(&[
        (
            "[nan,1] | [.[0:1], (. | .[0:1])]",
            "",
            "[[null],[null]]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | [(. | .[1:]), (.[1:] | .)]",
            "",
            "[[2,3],[2,3]]\n",
            "",
            0,
        ),
        (
            "\"abc\" | [.[0:1], (. | .[0:1])]",
            "",
            "[\"a\",\"a\"]\n",
            "",
            0,
        ),
        ("null | [.[0:1], (. | .[0:1])]", "", "[null,null]\n", "", 0),
        (
            "{\"a\":[1,2,3]} | [(.a | .[1:]), (.a | .[1:] | .[0]), (.a[1:] | .[-1])]",
            "",
            "[[2,3],2,3]\n",
            "",
            0,
        ),
        (
            "[[1,2],[3,4]] | {h: (.[1:] | .[0] | .[:1]), t: (. | .[0][1:])}",
            "",
            "{\"h\":[3],\"t\":[2]}\n",
            "",
            0,
        ),
        ("{\"a\":1} | [.[0:1]?, (. | .[0:1])?]", "", "[]\n", "", 0),
        (
            "{\"a\":1} | try [(. | .[0:1])] catch .",
            "",
            "\"Cannot index object with object\"\n",
            "",
            0,
        ),
        (
            "[1] | try [(.[0:] | .a)] catch .",
            "",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
    ])
}
