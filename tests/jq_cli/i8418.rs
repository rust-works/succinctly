//! #8418: a slice bound with `as` inside a fold step (`[., 1] | .[0:1] as $a | [., $a]`) had no
//! owned door: the bind door took a count only, so the step bridged, the input was written out as
//! text and the state came back as a tree sharing nothing with it. Its text doubled every step, and
//! `reduce range(30) as $i (0; [., 1] | .[0:1] as $a | [., $a]) | . as $x | 1` was killed at a 3 GB
//! cap on `succinctly jq`'s default route, where jq 1.7.1 answers at once. The bind door now binds
//! the slice the slice door answers as one shared marker, so `$a` is the window itself, as jq's is.
//!
//! The rows run on every route [`super::i8310::check`] does, except those that bind or read the
//! fold's result at N = 30 (see [`the_issues_rows_answer_at_once_on_the_cli_8418`]). Every expected
//! answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program.

use std::process::Command;

use anyhow::Result;

use super::i8310::check;
use crate::{spawn_with_signal_retry, succinctly_bin};

/// A fold whose step binds a slice of its state and builds with it keeps the windows it builds, so
/// N = 30 answers at once, as in jq, on every route the shipped evaluators included. The result is
/// not printed: its text doubles every step.
#[test]
fn a_fold_binding_a_slice_answers_at_depth_8418() -> Result<()> {
    check(&[
        (
            "reduce range(30) as $i (0; [., 1] | .[0:1] as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        // The value itself, at a depth small enough to print.
        (
            "reduce range(3) as $i (0; [., 1] | .[0:1] as $a | [., $a])",
            "",
            "[[[[[[0,1],[0]],1],[[[0,1],[0]]]],1],[[[[[0,1],[0]],1],[[[0,1],[0]]]]]]\n",
            "",
            0,
        ),
        (
            "reduce range(3) as $i (0; [., 1] | .[0:1] as $a | {a: ., b: $a})",
            "",
            "{\"a\":[{\"a\":[{\"a\":[0,1],\"b\":[0]},1],\"b\":[{\"a\":[0,1],\"b\":[0]}]},1],\"b\":[{\"a\":[{\"a\":[0,1],\"b\":[0]},1],\"b\":[{\"a\":[0,1],\"b\":[0]}]}]}\n",
            "",
            0,
        ),
    ])
}

/// The issue's row and its spellings, which bind the result (`. as $x | 1`) or read it, on
/// `succinctly jq`'s own routes: as given, and behind a recursive `def`, which the call machine
/// takes. Not on the shipped evaluators (`run_jq_shipped`): there a bind or a read of a value that
/// shares its subtrees as this one does costs the size of the tree it spells out, 2^N (#8419).
#[test]
fn the_issues_rows_answer_at_once_on_the_cli_8418() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for (program, want) in [
        (
            "reduce range(30) as $i (0; [., 1] | .[0:1] as $a | [., $a]) | . as $x | 1",
            "1\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | .[0:1] as $a | {a: ., b: $a}) | . as $x | 1",
            "1\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | .[1:] as $a | [.[0:1], $a]) | . as $x | 1",
            "1\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | .[0:1] as $a | [., $a]) | [.[0][1], (.[1] | length)]",
            "[1,1]\n",
        ),
    ] {
        for form in [program.to_string(), format!("{D}{program}")] {
            let (output, code) = spawn_with_signal_retry(
                || {
                    let mut command = Command::new(succinctly_bin());
                    command.args(["jq", "-nc", &form]);
                    command
                },
                None,
            )?;
            assert_eq!(
                (
                    String::from_utf8(output.stdout)?.as_str(),
                    String::from_utf8(output.stderr)?.as_str(),
                    code
                ),
                (want, "", 0),
                "{form}"
            );
        }
    }
    Ok(())
}

/// A slice bound with `as` reads as jq reads it: as the slice's own view (so `==` finds two views
/// of one storage identical before comparing `nan`), with bounds written several ways, `?`, a
/// string, `null`, shadowing, a destructuring pattern, the refusals (which stay the evaluator's),
/// and bodies the door does not answer.
#[test]
fn a_bound_slice_reads_as_jq_reads_it_8418() -> Result<()> {
    check(&[
        (
            "[nan,1] | .[0:1] as $a | [.[0:1], $a] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | .[0:1] as $a | [$a, $a] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | .[0:1] as $a | {x: $a, y: .[0:1]} | .x == .y",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | .[0:] as $a | [$a] | .[0] == ([nan,1] | .)",
            "",
            "false\n",
            "",
            0,
        ),
        (
            "[1,2,3] | .[1:] as $a | [., $a, .[0]]",
            "",
            "[[1,2,3],[2,3],1]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | .[1:] as $a | {x: $a, y: .[0], z: [$a]}",
            "",
            "{\"x\":[2,3],\"y\":1,\"z\":[[2,3]]}\n",
            "",
            0,
        ),
        (
            "[1,2,3] | .[1:] as $a | [$a, ($a | length)]",
            "",
            "[[2,3],2]\n",
            "",
            0,
        ),
        ("[1,2,3] | .[1:] as $a | $a", "", "[2,3]\n", "", 0),
        (
            "[1,2,3] | .[-1:] as $a | [$a, .[:1]]",
            "",
            "[[3],[1]]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | 1 as $i | .[$i:] as $a | [$a]",
            "",
            "[[2,3]]\n",
            "",
            0,
        ),
        ("[1,2,3] | .[1:]? as $a | [$a]", "", "[[2,3]]\n", "", 0),
        ("[1,2,3] | .[1.5:] as $a | [$a]", "", "[[2,3]]\n", "", 0),
        (
            "[1,2] | .[0:1] as $a | (.[1:] as $a | [$a]), [$a]",
            "",
            "[[2]]\n[[1]]\n",
            "",
            0,
        ),
        (
            "\"abc\" | .[1:] as $s | [., $s]",
            "",
            "[\"abc\",\"bc\"]\n",
            "",
            0,
        ),
        (
            "\"abc\" | .[1:2] as $s | {s: $s, t: .[0:1]}",
            "",
            "{\"s\":\"b\",\"t\":\"a\"}\n",
            "",
            0,
        ),
        ("null | .[0:1] as $a | [., $a]", "", "[null,null]\n", "", 0),
        (
            "{\"a\":1} | try (.[0:1] as $a | [$a]) catch .",
            "",
            "\"Cannot index object with object\"\n",
            "",
            0,
        ),
        (
            "5 | try (.[0:1] as $a | [$a]) catch .",
            "",
            "\"Cannot index number with object\"\n",
            "",
            0,
        ),
        (
            "[1,2,3] | try (.[\"a\":] as $a | [$a]) catch .",
            "",
            "\"Array/string slice indices must be integers\"\n",
            "",
            0,
        ),
        (
            "[1,2,3] | .[0:2] as [$x, $y] | [$y, $x]",
            "",
            "[2,1]\n",
            "",
            0,
        ),
        (
            "[[1,2],3] | .[0:1] as $a | [$a, $a[0], .[1:]]",
            "",
            "[[[1,2]],[1,2],[3]]\n",
            "",
            0,
        ),
        (
            "[1,2,3] as $d | $d | .[1:] as $a | [$a, $d]",
            "",
            "[[2,3],[1,2,3]]\n",
            "",
            0,
        ),
    ])
}
