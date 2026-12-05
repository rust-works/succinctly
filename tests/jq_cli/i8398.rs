//! #8398: a slice inside an array or object constructor over an owned value (`[.[0:2], .[0:1]]`,
//! `{a: ., b: .[0:1]}`) had no owned door, so the construction bridged: the input was written out
//! as text and the answer read back as a tree that shared nothing with it. A fold building one each
//! step (`reduce range(N) as $i (0; [., 1] | [.[0:2], .[0:1]])`) doubled its state's text every step
//! and was killed at a 3 GB cap at N = 24, where jq 1.7.1 answers N = 30 at once. The construct door
//! now reads a slice operand as the lone `.[a:b]` stage does, a window on the input's storage.
//!
//! The rows run on every route [`super::i8310::check`] does. Every expected answer was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with the same program.

use std::process::Command;

use anyhow::Result;

use super::i8310::check;
use crate::{spawn_with_signal_retry, succinctly_bin};

/// A fold whose step builds a constructor of slices of its state keeps the windows it builds, so
/// N = 30 answers at once, as in jq, on every route the shipped evaluators included. The result is
/// not printed: its text doubles every step.
#[test]
fn a_fold_building_slices_in_a_constructor_answers_at_depth_8398() -> Result<()> {
    check(&[
        (
            "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        // The value itself, at a depth small enough to print.
        (
            "reduce range(3) as $i (0; [., 1] | [., .[0:1]])",
            "",
            "[[[[[[0,1],[0]],1],[[[0,1],[0]]]],1],[[[[[0,1],[0]],1],[[[0,1],[0]]]]]]\n",
            "",
            0,
        ),
        (
            "reduce range(3) as $i (0; [., 1] | {a: ., b: .[0:1]})",
            "",
            "{\"a\":[{\"a\":[{\"a\":[0,1],\"b\":[0]},1],\"b\":[{\"a\":[0,1],\"b\":[0]}]},1],\"b\":[{\"a\":[{\"a\":[0,1],\"b\":[0]},1],\"b\":[{\"a\":[0,1],\"b\":[0]}]}]}\n",
            "",
            0,
        ),
    ])
}

/// The issue's rows, which bind the result (`. as $x | 1`), and reads of the result, on
/// `succinctly jq`'s own routes: as given, and behind a recursive `def`, which the call machine
/// takes. Not on the shipped evaluators (`run_jq_shipped`): there a bind or a read of a value that
/// shares its subtrees as this one does costs the size of the tree it spells out, 2^N, whatever the
/// fold did, which is a cost of its own.
#[test]
fn the_issues_rows_answer_at_once_on_the_cli_8398() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for (program, want) in [
        (
            "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]]) | . as $x | 1",
            "1\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | [., .[0:1]]) | . as $x | 1",
            "1\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | {a: ., b: .[0:1]}) | . as $x | 1",
            "1\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]]) | [.[0][1], (.[1] | length)]",
            "[1,1]\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | [., .[0:1]]) | [.[0][1], (.[1] | length)]",
            "[1,1]\n",
        ),
        (
            "reduce range(30) as $i (0; [., 1] | {a: ., b: .[0:1]}) | [.a[1], (.b | length)]",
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

/// A constructor of slices answers as jq does on every input: bounds written several ways, `?`, a
/// string, `null`, the refusals (which stay the evaluator's), a slice of a bound array, and the
/// identity jq keeps for a slice of the whole array.
#[test]
fn slices_in_a_constructor_read_as_jq_reads_them_8398() -> Result<()> {
    check(&[
        (
            "[1,2,3] | [.[1:], .[:1], .[5:], .[-1:]]",
            "",
            "[[2,3],[1],[],[3]]\n",
            "",
            0,
        ),
        ("[1,2,3] | [.[1:]?, (.[:1])]", "", "[[2,3],[1]]\n", "", 0),
        ("[1,2,3] | [.[1:]?]", "", "[[2,3]]\n", "", 0),
        (
            "[1,2,3] | [.[1.5:2.5], .[null:1]]",
            "",
            "[[2,3],[1]]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | {a: .[1:]?, b: [.[:-1]]}",
            "",
            "{\"a\":[2,3],\"b\":[[1,2]]}\n",
            "",
            0,
        ),
        (
            "[[1,2],3] | [.[0:1], {k: .[1:]}, [.[:0]]]",
            "",
            "[[[1,2]],{\"k\":[3]},[[]]]\n",
            "",
            0,
        ),
        ("\"abc\" | [.[1:], .[:1]]", "", "[\"bc\",\"a\"]\n", "", 0),
        (
            "\"abc\" | {a: .[1:2], b: [.[0:1]]}",
            "",
            "{\"a\":\"b\",\"b\":[\"a\"]}\n",
            "",
            0,
        ),
        ("null | [.[0:1], .[1:]]", "", "[null,null]\n", "", 0),
        (
            "{\"a\":1} | try [.[0:1]] catch .",
            "",
            "\"Cannot index object with object\"\n",
            "",
            0,
        ),
        (
            "5 | try [.[0:1]] catch .",
            "",
            "\"Cannot index number with object\"\n",
            "",
            0,
        ),
        (
            "[1,2,3] as $a | [$a[0:1], $a[1:]]",
            "",
            "[[1],[2,3]]\n",
            "",
            0,
        ),
        // A slice of the whole array is the array itself in jq, so it is `==` the input by identity
        // although `nan == nan` is not.
        (
            "[nan] as $a | $a | [.[0:1]] | .[0] == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | [.[0:]] | .[0] == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | [.[0:1], .] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
    ])
}
