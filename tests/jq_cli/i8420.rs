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

use std::process::Command;

use anyhow::Result;

use super::i8310::check;
use crate::{spawn_with_signal_retry, succinctly_bin};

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
