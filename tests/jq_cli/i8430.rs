//! #8430: #8418 gave the owned bind door a slice source (`.[0:1] as $a | [., $a]`), read as a window
//! on the input's storage, but only a bare slice: a slice spelled through a pipe (`(.[0:1] | .)`,
//! `(. | .[0:1])`, `([.[0:1]] | .[0])`) or under `first` / `last` declined, so the bind went through
//! the re-index bridge, which wrote the value out as text and read it back as a tree sharing nothing
//! with it. On the shipped evaluators a fold binding one each step doubled its state's text every
//! step, and `reduce range(30) as $i (0; [., 1] | (.[0:1] | .) as $a | [., $a]) | 1` was killed at
//! an 8 GB cap where jq 1.7.1 answers at once. `succinctly jq` answered it already, plain and on the
//! call machine (since #8428), at a cost that grew with every step. The bind door now reads such a
//! source as a constructor's pipe operand is read (#8420's stage-by-stage read), and `first(f)` /
//! `last(f)` of one as that one value.
//!
//! The rows run on every route [`super::i8310::check`] does, except those that bind the fold's
//! result at N = 30 (see [`the_issues_rows_answer_at_once_on_the_cli_8430`]). Every expected answer
//! was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program and input (`-n` where
//! the row has none).

use std::process::Command;

use anyhow::Result;

use super::i8310::check;
use crate::{spawn_with_signal_retry, succinctly_bin};

/// A fold whose step binds a slice of its state through a pipe, `first` or `last` and builds with
/// it keeps the windows it builds, so N = 30 answers at once, as in jq, on every route the shipped
/// evaluators included. The result is not printed: its text doubles every step. This is the test
/// that guards the door, through the shipped evaluators: before #8430 the CLI routes answered these
/// rows, and the shipped evaluators were killed at an 8 GB cap.
#[test]
fn a_slice_bound_through_a_pipe_or_first_answers_at_depth_8430() -> Result<()> {
    check(&[
        (
            "reduce range(30) as $i (0; [., 1] | (.[0:1] | .) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | first(.[0:1]) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | last(.[0:1]) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | (. | .[0:1]) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | (.[0:2] | .[0:1]) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | first(. | .[0:1]) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(30) as $i (0; [., 1] | ([.[0:1]] | .[0]) as $a | [., $a]) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        (
            "reduce range(3) as $i (0; [., 1] | (.[0:1] | .) as $a | [., $a])",
            "",
            "[[[[[[0,1],[0]],1],[[[0,1],[0]]]],1],[[[[[0,1],[0]],1],[[[0,1],[0]]]]]]\n",
            "",
            0,
        ),
        (
            "reduce range(3) as $i (0; [., 1] | first(.[0:1]) as $a | {a: ., b: $a})",
            "",
            "{\"a\":[{\"a\":[{\"a\":[0,1],\"b\":[0]},1],\"b\":[{\"a\":[0,1],\"b\":[0]}]},1],\"b\":[{\"a\":[{\"a\":[0,1],\"b\":[0]},1],\"b\":[{\"a\":[0,1],\"b\":[0]}]}]}\n",
            "",
            0,
        ),
    ])
}

/// The issue's rows, which bind the fold's result (`. as $x | 1`), on `succinctly jq`'s own routes:
/// as given, and behind a recursive `def`, which the call machine takes. Not on the shipped
/// evaluators (`run_jq_shipped`), where a bind of a value that shares its subtrees as this one does
/// costs the size of the tree it spells out, 2^N (#8419). These rows answered on the CLI before
/// #8430 too (since #8428), so they pin the answer; the depth test above pins the door.
#[test]
fn the_issues_rows_answer_at_once_on_the_cli_8430() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for program in [
        "reduce range(30) as $i (0; [., 1] | (.[0:1] | .) as $a | [., $a]) | . as $x | 1",
        "reduce range(30) as $i (0; [., 1] | first(.[0:1]) as $a | [., $a]) | . as $x | 1",
        "reduce range(30) as $i (0; [., 1] | last(.[0:1]) as $a | [., $a]) | . as $x | 1",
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
                ("1\n", "", 0),
                "{form}"
            );
        }
    }
    Ok(())
}

/// What such a bind holds: the identity `jv_equal` finds between a bound window and a slice of the
/// same storage (over a literal, since the shipped evaluators' child reads strict JSON), a string's
/// and a `null`'s slices, a refusal and its `?` and `try`, a pipe that ends in a static read, a
/// literal or a constructor, `first` of a generator and of nothing, a destructuring bind, and a
/// nested bind. Every row held before #8430 as well: it pins that the door answers as the bridge did.
#[test]
fn a_slice_bound_through_a_pipe_or_first_reads_as_jq_8430() -> Result<()> {
    check(&[
        (
            "[nan,1] | (.[0:1] | .) as $a | [.[0:1], $a] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | first(.[0:1]) as $a | [$a, $a] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | ({a: .[0:1]} | .a) as $a | [$a, .[0:1]] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan,1] | ({a: .[0:1]} | .) as $o | [$o, $o] | .[0] == .[1]",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "(.[1:] | .[0:1]) as $a | [$a, .]",
            "[1,2,3]",
            "[[2],[1,2,3]]\n",
            "",
            0,
        ),
        ("first(.[5:]) as $a | [$a]", "[1,2,3]", "[[]]\n", "", 0),
        (
            "(.[1:] | .[0:1]) as $a | [$a, .]",
            "\"abc\"",
            "[\"b\",\"abc\"]\n",
            "",
            0,
        ),
        (
            "first(.[1:]) as $a | {a: $a}",
            "\"abc\"",
            "{\"a\":\"bc\"}\n",
            "",
            0,
        ),
        ("(.[1:] | .) as $a | [$a]", "null", "[null]\n", "", 0),
        ("first(.[0:1]) as $a | [$a]", "null", "[null]\n", "", 0),
        (
            "(.[0:1] | .) as $a | [$a]",
            "{\"a\":1}",
            "",
            "jq: error (at <stdin>:0): Cannot index object with object\n",
            5,
        ),
        (
            "first(.[0:1]) as $a | [$a]",
            "{\"a\":1}",
            "",
            "jq: error (at <stdin>:0): Cannot index object with object\n",
            5,
        ),
        (
            "try ((.[0:1] | .) as $a | [$a]) catch .",
            "{\"a\":1}",
            "\"Cannot index object with object\"\n",
            "",
            0,
        ),
        ("(.[0:1]? | .) as $a | [$a]", "1", "", "", 0),
        ("first(.[0:1]?) as $a | [$a]", "1", "", "", 0),
        (
            "(.[0:1] | .[0]) as $a | [$a, $a + 1]",
            "[1,2]",
            "[1,2]\n",
            "",
            0,
        ),
        ("(.[0:1] | 5) as $a | [$a]", "[1,2]", "[5]\n", "", 0),
        (
            "(.[0:1] | [.]) as $a | [$a, .]",
            "[1,2]",
            "[[[1]],[1,2]]\n",
            "",
            0,
        ),
        (
            "(.[0:1] | .a) as $a | [$a]",
            "[1,2]",
            "",
            "jq: error (at <stdin>:0): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "first(.[0:1], .[1:]) as $a | [$a]",
            "[1,2]",
            "[[1]]\n",
            "",
            0,
        ),
        ("first(empty) as $a | [$a]", "[1,2]", "", "", 0),
        ("(.[0:1] | .) as $a | $a", "[1,2]", "[1]\n", "", 0),
        ("(.[0:1] | .) as [$p] | [$p]", "[1,2]", "[1]\n", "", 0),
        (
            "(.[0] | .[0:1]) as $a | [., $a]",
            "[[1,2],3]",
            "[[[1,2],3],[1]]\n",
            "",
            0,
        ),
        (
            "first(.[0] | .[1:]) as $a | [$a]",
            "[[1,2],3]",
            "[[2]]\n",
            "",
            0,
        ),
        (
            ". as $x | (.[0:1] | .) as $a | [$x, $a]",
            "[1,2]",
            "[[1,2],[1]]\n",
            "",
            0,
        ),
    ])
}
