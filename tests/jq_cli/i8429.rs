//! #8429: `last(f)` over a `foreach` whose state doubles by sharing (`[., .]`) ran out of memory on
//! `succinctly jq`'s default route: `last(foreach range(30) as $i (.; [., .])) | 1` on stdin `0` was
//! killed at a 2 GB cap, where jq 1.7.1 answers at once and the same fold spelled with `reduce`
//! did too. The `foreach` kept its state shared; `last` did not. It runs as the `reduce` jq defines
//! it by, its accumulator the last value boxed as `[v]` (#5377, #7518), and its closing `.[]?` ran
//! as the second stage of a pipe, where the owned `[v]` met no door and went through the re-index
//! bridge, which spelled `v` out at its full size, 2^30 leaves. Both evaluators now unbox the
//! accumulator themselves.
//!
//! The rows run on every route [`super::i8310::check`] does, except those that bind or read the
//! result at N = 30 or need the path-mode route (see
//! [`the_issues_rows_answer_at_once_on_every_cli_route_8429`]). Every expected answer was captured
//! from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program and input.

use std::process::Command;

use anyhow::Result;

use super::i8310::check;
use crate::{spawn_with_signal_retry, succinctly_bin};

/// `last` over a `foreach` whose state shares its subtrees keeps them shared, so N = 30 answers at
/// once, over standard input and with `-n`, on every route the shipped evaluators included. The
/// result is not printed: its text doubles every step.
#[test]
fn last_of_a_sharing_foreach_answers_at_depth_8429() -> Result<()> {
    check(&[
        (
            "last(foreach range(30) as $i (.; [., .])) | 1",
            "0",
            "1\n",
            "",
            0,
        ),
        (
            "last(foreach range(30) as $i (.; [., .]; .)) | 1",
            "0",
            "1\n",
            "",
            0,
        ),
        (
            "0 | last(foreach range(30) as $i (.; [., .])) | 1",
            "",
            "1\n",
            "",
            0,
        ),
        // The value itself, at a depth small enough to print.
        (
            "last(foreach range(3) as $i (.; [., .]))",
            "0",
            "[[[0,0],[0,0]],[[0,0],[0,0]]]\n",
            "",
            0,
        ),
        (
            "[last(foreach range(3) as $i (0; [., .]))] | length",
            "",
            "1\n",
            "",
            0,
        ),
    ])
}

/// What `last` answers is unchanged: its last value whatever its type (a `null`, an empty array,
/// an object and a `[null]` shaped like the box it is held in among them), the error after the last
/// value with and without `?`, a `break`, `last` inside `path`, and the value itself rather than a
/// copy (`==` finds a NaN-holding value identical to its source before it compares
/// the NaN). `last(empty)` is left out: succinctly answers nothing there, as jq 1.8 does, where
/// 1.7.1 answers `null` (the `man-last-empty` ledger entry, #7518).
#[test]
fn last_answers_as_jq_does_8429() -> Result<()> {
    check(&[
        ("last(null)", "", "null\n", "", 0),
        ("[last(empty, null)]", "", "[null]\n", "", 0),
        ("last(range(5))", "", "4\n", "", 0),
        ("last(range(3) | [.])", "", "[2]\n", "", 0),
        ("last(1, [2], {\"a\": 3})", "", "{\"a\":3}\n", "", 0),
        ("last(1, [])", "", "[]\n", "", 0),
        ("last(1, \"x\")", "", "\"x\"\n", "", 0),
        ("{\"a\":1} | last(1, .)", "", "{\"a\":1}\n", "", 0),
        (
            "last(foreach range(3) as $i (0; .+1; [., $i]))",
            "",
            "[3,2]\n",
            "",
            0,
        ),
        (
            "[last(foreach (1,2) as $i (0; . + $i; if $i == 2 then empty else . end))]",
            "",
            "[1]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | last(foreach range(2) as $i (.; .[1:]))",
            "",
            "[3]\n",
            "",
            0,
        ),
        ("try last(1, error(\"x\")) catch .", "", "\"x\"\n", "", 0),
        ("[last(1, error(\"x\"))?]", "", "[]\n", "", 0),
        // A last value that looks like the box `last` holds it in.
        ("[last(1, [null])]", "", "[[null]]\n", "", 0),
        ("[last([null])]", "", "[[null]]\n", "", 0),
        // `last` in a path expression: the empty path over `null`, a refusal over an array.
        ("path(last(range(3) as $i | .[$i]))", "", "[]\n", "", 0),
        (
            "[1,2,3] | path(last(range(3) as $i | .[$i]))",
            "",
            "",
            "jq: error (at <unknown>): Invalid path expression with result 3\n",
            5,
        ),
        (
            "[1,2,3] | try path(last(range(3) as $i | .[$i])) catch .",
            "",
            "\"Invalid path expression with result 3\"\n",
            "",
            0,
        ),
        ("last(label $f | 1, 2, break $f, 3)", "", "2\n", "", 0),
        ("[nan] | last(1, .) == .", "", "true\n", "", 0),
        ("{\"a\":[nan]} | last(1, .a) == .a", "", "true\n", "", 0),
        (
            "[nan] | last(foreach (1,2) as $i (.; .)) == .",
            "",
            "true\n",
            "",
            0,
        ),
    ])
}

/// The issue's rows and their spellings, which bind the result (`. as $x | 1`) or read it, on
/// `succinctly jq`'s own routes: as given, behind a recursive `def` (the call machine), and behind
/// a path-mode binding (`([1] | .[null:2] = []) as $qq |`), over standard input `0` and with `-n`.
#[test]
fn the_issues_rows_answer_at_once_on_every_cli_route_8429() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    const P: &str = "([1] | .[null:2] = []) as $qq | ";
    for (program, stdin, want) in [
        (
            "last(foreach range(30) as $i (.; [., .])) | 1",
            Some("0"),
            "1\n",
        ),
        (
            "last(foreach range(30) as $i (.; [., .])) | . as $x | 1",
            Some("0"),
            "1\n",
        ),
        (
            "last(foreach range(30) as $i (.; [., .]; .)) | 1",
            Some("0"),
            "1\n",
        ),
        (
            "last(foreach range(30) as $i (.; [., .])) | [(.[1] | length), length]",
            Some("0"),
            "[2,2]\n",
        ),
        (
            "0 | last(foreach range(30) as $i (.; [., .])) | 1",
            None,
            "1\n",
        ),
        (
            "last(foreach range(30) as $i (0; [., .])) | . as $x | 1",
            None,
            "1\n",
        ),
    ] {
        for form in [
            program.to_string(),
            format!("{D}{program}"),
            format!("{P}{program}"),
        ] {
            let (output, code) = spawn_with_signal_retry(
                || {
                    let mut command = Command::new(succinctly_bin());
                    command.args(["jq", "-c"]);
                    if stdin.is_none() {
                        command.arg("-n");
                    }
                    command.arg(&form);
                    command
                },
                stdin.map(str::as_bytes),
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
