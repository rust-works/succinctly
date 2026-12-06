//! #8420: a constructor operand that is a pipe with a slice stage (`[.[0:1], (. | .[0:1])]`,
//! `(.[0:2] | .[0:1])`, `[.[0:1]][0]`) had no owned door. #8398 gave a bare slice operand one, a
//! window on the input's storage, but a pipe operand went to the static-read door, which declined
//! on its slice stage, so the whole construction went through the re-index bridge: the value was
//! written out as text and read back, at its full size where its subtrees share storage. A fold
//! building one each step (`reduce range(30) as $i (0; [., 1] | [.[0:2], (. | .[0:1])]) | 1`) was
//! killed at a 3 GB cap where jq 1.7.1 answers at once. The construct door now reads a pipe operand
//! stage by stage: a slice stage as the lone `.[a:b]` stage is read, a run of static `.name` /
//! `.[n]` steps as before.
//!
//! The slices it reads are windows, as jq's views are, so `jv_equal`'s identity holds between them:
//! the identity rows below hold the door to the answer #8413 gives the bridge's slices
//! (`tests/jq_cli/i8413.rs` pins the two spellings it shares with the issue there).
//!
//! The rows run on every route [`super::i8310::check`] does. Every expected answer was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with the same program.

use std::process::Command;

use anyhow::Result;

use super::i8310::check;
use crate::{spawn_with_signal_retry, succinctly_bin};

/// The issue's spellings (its own two rows are #8413's): a slice behind identity stages, nested
/// parentheses, an object constructor, `?`, an open bound, a slice of a slice, which jq reads as a
/// view on the same storage at the same offset, a slice read back out of a constructor, and a slice
/// of a bound array.
#[test]
fn a_slice_in_a_pipe_operand_is_the_same_view_as_jq_reads_it_8420() -> Result<()> {
    let rows: Vec<(&str, &str, &str, &str, i32)> = [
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

/// Rows from #8422's review: a literal and a constructor stage each on its own, and jq's 64K rule
/// through a pipe: jq copies a slice whose offset reaches 65,536 rather than keeping a view, so two
/// such slices are no longer identical and `nan == nan` decides (`false`), where one offset short of
/// it they are views at one offset (`true`).
#[test]
fn a_lone_stage_and_the_view_offset_read_as_jq_through_a_pipe_8420() -> Result<()> {
    check(&[
        (
            "[1,2] | [(. | 1.50), ([.[0:1]] | .[0])]",
            "",
            "[1.50,[1]]\n",
            "",
            0,
        ),
        (
            "[1,2] | try [(1 | .a)] catch .",
            "",
            "\"Cannot index number with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (
            "[range(70000)]+[nan] | [.[65536:], (.[60000:] | .[5536:])] | .[0]==.[1]",
            "",
            "false\n",
            "",
            0,
        ),
        (
            "[range(70000)]+[nan] | [.[65535:], (.[60000:] | .[5535:])] | .[0]==.[1]",
            "",
            "true\n",
            "",
            0,
        ),
    ])
}

/// The issue's row over a document read from standard input (`NaN` is jq's input spelling), on
/// `succinctly jq`'s own routes: as given, behind a recursive `def` (the call machine), and that
/// with every document read through its index. Not through `i8310::check`, whose shipped-evaluator
/// child parses its input as strict JSON and refuses `NaN`.
#[test]
fn the_issues_row_over_stdin_answers_as_jq_8420() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";
    let program = "[.[0:1], (. | .[0:1])] | .[0]==.[1]";
    for (form, nodes) in [
        (program.to_string(), false),
        (format!("{D}{program}"), false),
        (format!("{D}{program}"), true),
    ] {
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(succinctly_bin());
                command.args(["jq", "-c", &form]).env_remove(NODES);
                if nodes {
                    command.env(NODES, "0");
                }
                command
            },
            Some(b"[NaN,1]".as_slice()),
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
                code
            ),
            ("true\n", "", 0),
            "{form} (document nodes off: {nodes})"
        );
    }
    Ok(())
}

/// A fold whose step builds a constructor with a sliced pipe operand keeps the windows it builds,
/// so N = 30 answers at once, as in jq, on every route the shipped evaluators included. The result
/// is not printed: its text doubles every step.
#[test]
fn a_fold_building_a_sliced_pipe_operand_answers_at_depth_8420() -> Result<()> {
    check(&[
        (
            "reduce range(30) as $i (0; [., 1] | [.[0:2], (. | .[0:1])]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | [., (.[0:2] | .[0:1])]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        // The value itself, at a depth small enough to print.
        (
            "reduce range(3) as $i (0; [., 1] | [., (.[0:2] | .[0:1])])",
            "",
            "[[[[[[0,1],[0]],1],[[[0,1],[0]]]],1],[[[[[0,1],[0]],1],[[[0,1],[0]]]]]]\n",
            "",
            0,
        ),
    ])
}
