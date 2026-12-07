//! #8468: #8448 let a `path(f)` or `getpath(P)` that raises or stops leave a construction without the
//! re-index bridge, but the shapes around it that no door read still sent a value whose subtrees
//! share storage to the bridge, which wrote it out at its full size. Over the fold of
//! [`super::i8433`] and over `reduce range(30) as $_ (0; [., .])`, each row below was killed at a 3 GB
//! cap on the plain route (and the last two on the call machine too), where jq 1.7.1 answers at once:
//!
//! - a `try` around a pipe a raising construction leads, `try ... catch error`, a lone `getpath`
//!   that raises, and `?` and `try` around `limit`;
//! - `label $out | path(..) | ., break $out`, `first(path(..)) | length` and `isempty`;
//! - a `limit` count that is not a literal number (`1,2`, `error("n")`, `"a"`, `[1]`);
//! - the #8448 rows under `isempty`, `first`, `any`, `//`, `as`, `?//`, `reduce`, `foreach` and
//!   `label`;
//! - `del(.[0].a?)` and `.[0] | to_entries` on every route, the call machine's included.
//!
//! The rows run on every route [`super::i8310::check`] does and behind a path-mode binding, through
//! [`super::i8448::check_all_within`], which holds each run to a deadline. Every expected answer was
//! captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program.
//!
//! [`a_raising_or_stopped_stage_answers_at_depth_8468`] is the regression test.
//! [`a_raising_or_stopped_stage_reads_as_jq_8468`] runs the same control flow over a small value,
//! where nothing is large: a fidelity guard on what the new reading of `try`, `label`, `limit`,
//! `first`, `isempty`, `error` and the pipes answers.

use anyhow::Result;

use super::i8310::Row;
use super::i8448::check_all_within;

/// The two states every row at depth reads: folds whose steps share their subtrees, so their text
/// doubles every step while their trees grow by a node or two.
const FOLDS: [&str; 2] = [
    "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])",
    "reduce range(30) as $_ (0; [., .])",
];

/// Each issue shape at N = 30, after each of [`FOLDS`] (whose answers agree). Each run is killed at
/// [`super::i8448`]'s deadline, so a regression fails there.
#[test]
fn a_raising_or_stopped_stage_answers_at_depth_8468() -> Result<()> {
    const ROWS: &[(&str, &str, &str, i32)] = &[
        (
            "try ([path(.[0].a)] | length) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("[label $out | path(..) | ., break $out]", "[[]]\n", "", 0),
        (
            "[try path(.[0].a) catch error]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "getpath([0,\"a\"])",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "try getpath([0,\"a\"]) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("[limit(1,2; path(..))]", "[[],[],[0]]\n", "", 0),
        (
            "[limit(error(\"n\"); path(..))]",
            "",
            "jq: error (at <unknown>): n\n",
            5,
        ),
        (
            "[limit(\"a\"; path(..))]",
            "",
            "jq: error (at <unknown>): string (\"a\") and number (1) cannot be subtracted\n",
            5,
        ),
        (
            "[limit([1]; path(..))]",
            "",
            "jq: error (at <unknown>): array ([1]) and number (1) cannot be subtracted\n",
            5,
        ),
        (
            "[try limit(1; path(.[0].a)) catch .]",
            "[\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        ("[limit(1; path(.[0].a))?]", "[]\n", "", 0),
        (
            "[limit(1; try path(.[0].a) catch .)]",
            "[\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        ("first(path(..)) | length", "0\n", "", 0),
        ("isempty(first(path(..)))", "false\n", "", 0),
        ("[limit(1; path(..)) | length]", "[0]\n", "", 0),
        (
            "isempty([path(.[0].a)])",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "first([path(.[0].a)])",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "any([path(.[0].a)]; .)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[path(.[0].a)] // 1",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[path(.[0].a)] as $x | 1",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("[[path(.[0].a)]?]", "[]\n", "", 0),
        (
            ".[0] | try [path(.a)] catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (
            "reduce [path(.[0].a)] as $x (0; 1)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "foreach [path(.[0].a)] as $x (0; 1)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "label $f | [path(.[0].a)]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[path(.[0].a)] as [$x] ?// $x | 1",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[[path(.[0].a)] as [$x] ?// $x | $x]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("del(.[0].a?) | length", "2\n", "", 0),
        ("[.[0] | to_entries | length]", "[2]\n", "", 0),
    ];
    let programs: Vec<String> = FOLDS
        .iter()
        .flat_map(|fold| {
            ROWS.iter()
                .map(move |(tail, ..)| format!("{fold} | {tail}"))
        })
        .collect();
    let rows: Vec<Row<'_>> = ROWS
        .iter()
        .cycle()
        .zip(&programs)
        .map(|(&(_, out, err, code), program)| (program.as_str(), "", out, err, code))
        .collect();
    check_all_within(&rows)
}

/// A fidelity guard, not a regression test: the same control flow over a small value the shipped
/// evaluators hold as a tree (a one-step fold of a literal): `limit` counts of every kind (jq 1.7.1
/// takes every output for `null`, a boolean or a NaN, raises jq's subtraction error for a string or
/// a container on `f`'s first output, and runs `f` once per count), nested and shadowed labels, `try`
/// handlers that raise again, answer nothing or several values, and `isempty`, `first`, `//`, `as`
/// and the folds over a source that raises.
#[test]
fn a_raising_or_stopped_stage_reads_as_jq_8468() -> Result<()> {
    const HEAD: &str = "reduce range(1) as $_ ([1,[2,3],{\"a\":[4]}]; .)";
    const ROWS: &[(&str, &str, &str, i32)] = &[
        ("[limit(1,2; path(..))]", "[[],[],[0]]\n", "", 0),
        (
            "[limit(null; path(..))]",
            "[[],[0],[1],[1,0],[1,1],[2],[2,\"a\"],[2,\"a\",0]]\n",
            "",
            0,
        ),
        ("[limit(true; .[])]", "[1,[2,3],{\"a\":[4]}]\n", "", 0),
        (
            "[limit(nan; path(..))]",
            "[[],[0],[1],[1,0],[1,1],[2],[2,\"a\"],[2,\"a\",0]]\n",
            "",
            0,
        ),
        ("[limit(-nan; .[])]", "[1,[2,3],{\"a\":[4]}]\n", "", 0),
        (
            "[limit({}; path(..))]",
            "",
            "jq: error (at <unknown>): object ({}) and number (1) cannot be subtracted\n",
            5,
        ),
        ("[limit(\"a\"; empty)]", "[]\n", "", 0),
        (
            "[limit(\"a\"; path(.[1].a))]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[limit(1, \"a\"; path(..))]",
            "",
            "jq: error (at <unknown>): string (\"a\") and number (1) cannot be subtracted\n",
            5,
        ),
        ("[limit(0.5; path(..))]", "[[]]\n", "", 0),
        (
            "[limit(-1; path(.[1][0], .[2].a))]",
            "[[1,0],[2,\"a\"]]\n",
            "",
            0,
        ),
        (
            "[limit(1, error(\"n\"); path(..))]",
            "",
            "jq: error (at <unknown>): n\n",
            5,
        ),
        ("[label $out | path(..) | ., break $out]", "[[]]\n", "", 0),
        (
            "[label $out | path(..) | select(length == 2) | ., break $out]",
            "[[1,0]]\n",
            "",
            0,
        ),
        (
            "[label $a | label $b | path(..) | ., break $a]",
            "[[]]\n",
            "",
            0,
        ),
        (
            "[label $a | (label $b | path(..) | ., break $b), 5]",
            "[[],5]\n",
            "",
            0,
        ),
        (
            "[label $a | label $a | path(..) | ., break $a]",
            "[[]]\n",
            "",
            0,
        ),
        (
            "[try path(.[1].a) catch error]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[try path(.[0], .[1].a) catch error]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "try ([path(.[1].a)] | length) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("try ([path(.[1][0])] | length) catch .", "1\n", "", 0),
        (
            "try ([path(.[1].a)] | length) catch error",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("try (path(..) | error) catch .", "[]\n", "", 0),
        ("[try path(.[1].a) catch empty]", "[]\n", "", 0),
        (
            "[try path(.[1].a) catch (., \"c\")]",
            "[\"Cannot index array with string \\\"a\\\"\",\"c\"]\n",
            "",
            0,
        ),
        (
            "[try getpath([1,\"a\"]) catch (\"c\", .)]",
            "[\"c\",\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        (
            "getpath([1,\"a\"])",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("getpath([2,\"a\",0])", "4\n", "", 0),
        (
            "try getpath([1,\"a\"]) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("[first(path(..)) | length]", "[0]\n", "", 0),
        ("first(path(..)) | length", "0\n", "", 0),
        (
            "isempty(path(.[1].a))",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "isempty(first(path(.[1].a)))",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("isempty(path(.[1].a?))", "true\n", "", 0),
        ("[limit(1; path(.[1].a))?]", "[]\n", "", 0),
        (
            "[try limit(1; path(.[1].a)) catch .]",
            "[\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        (
            "[limit(1; try path(.[1].a) catch .)]",
            "[\"Cannot index array with string \\\"a\\\"\"]\n",
            "",
            0,
        ),
        ("[limit(2; path(.[0], .[1].a))?]", "[[0]]\n", "", 0),
        (
            "first([path(.[1].a)])",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "any([path(.[1].a)]; .)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[path(.[1].a)] // 1",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[path(.[1].a)] as $x | 1",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "reduce [path(.[1].a)] as $x (0; 1)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "[foreach [path(.[1].a)] as $x (0; 1)]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "label $f | [path(.[1].a)]",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("[[path(.[1].a)]?]", "[]\n", "", 0),
        ("del(.[1].a?) | length", "3\n", "", 0),
        ("del(.[1].a?)", "[1,[2,3],{\"a\":[4]}]\n", "", 0),
        ("[.[1] | to_entries | length]", "[2]\n", "", 0),
        (
            ".[1] | to_entries",
            "[{\"key\":0,\"value\":2},{\"key\":1,\"value\":3}]\n",
            "",
            0,
        ),
        (".[1] | keys_unsorted", "[0,1]\n", "", 0),
    ];
    let programs: Vec<String> = ROWS
        .iter()
        .map(|(tail, ..)| format!("{HEAD} | {tail}"))
        .collect();
    let rows: Vec<Row<'_>> = ROWS
        .iter()
        .zip(&programs)
        .map(|(&(_, out, err, code), program)| (program.as_str(), "", out, err, code))
        .collect();
    check_all_within(&rows)
}
