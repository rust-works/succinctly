//! #9181, row 2 and multi-stage `.[]`/collection-comma extensions of row 1, plus rows 4 and 5
//! regressions: a pipe nested as an operand answers yq's empty-stage rule (#6943) under
//! `--eval-all`, across multi-stage pipes after `.[]`/`.[]?`, and with commas directly inside any
//! collection, while multi-stage tails handed off per node still ask their own emptiness once over
//! the whole list. Every yq row was captured live from pinned `yq` v4.53.3 (`-o=json -I=0`), and
//! jq controls from `/usr/bin/jq` 1.7.1 (`-c`).

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const INPUT: &str = "a: {x: 1, y: 2}\nm: [{z: 1}, {q: 2}, {zz: 3}]\nl: [1, 2]\n";
const TWO: &str = "a: {x: 1, y: 2}\n---\na: {x: 3, y: 4}\n";
const THREE: &str = "a: {x: 1}\n---\nb: 2\n---\na: {x: ~}\n";

fn check(input: &str, extra: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut args = vec!["-o=json", "-I=0"];
    args.extend_from_slice(extra);
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} {extra:?}"
        );
    }
    Ok(())
}

/// #9181, row 2: `--eval-all` opens the nested-pipe empty-stage scope while keeping top-level
/// empty stages answered once over the whole document list.
#[test]
fn eval_all_re_emits_nested_operand_pipes_per_node_9181() -> Result<()> {
    check(
        TWO,
        &["--eval-all"],
        &[
            ("1 | [(.zz | 5), 6]", "[5,6]\n[5,6]\n"),
            ("1 | . | [(.zz | 5), 6]", "[5,6]\n[5,6]\n"),
            ("1 | {\"k\": (.zz | 5)}", "{\"k\":5}\n{\"k\":5}\n"),
            ("1 | (.yy // (.zz | 5))", "5\n5\n"),
            ("1 | ((.zz | 5) + 1)", "6\n6\n"),
            ("1 | ((.zz | 5) == 5)", "true\ntrue\n"),
            ("1 | \"a\\((.zz | 5))\"", "\"a5\"\n\"a5\"\n"),
            (
                "[.a.x] | [.[]? | {\"k\": (.zz | 5)}]",
                "[{\"k\":5},{\"k\":5}]\n",
            ),
            (
                "[.a.x, 2] | [.[] | {\"k\": (.zz | 5)}]",
                "[{\"k\":5},{\"k\":5},{\"k\":5},{\"k\":5}]\n",
            ),
            // Multi-stage empty tails handed off per document still re-emit once over the list.
            ("1 | .zz | (5 + 1)", "6\n"),
            ("1 | select(. == 1) | .zz | (5 + 1)", "6\n"),
            ("{\"a\": 1} | .a | .zz | (5 + 1)", "6\n"),
            ("(1 | .zz | 5) | [.]", "[5]\n"),
            ("1 | .zz | [(.yy | 5), 6]", "[]\n"),
            ("1 | .zz | {\"k\": (.yy | 5)}", "{\"k\":5}\n"),
            ("[1, 2] | [.[] | .zz | {\"k\": (.yy | 5)}]", "[{\"k\":5}]\n"),
        ],
    )?;
    // Non-JSON-identity documents (`doc.cursor == None` -> `YqContextNode::Owned`) hand off the
    // whole pipe directly to `RestPipe::run_owned` under `ReemitSuppressed`.
    check(
        "a: .inf\n---\nb: .inf\n",
        &["--eval-all"],
        &[
            ("1 | .zz | (5 + 1)", "6\n"),
            ("1 | [(.zz | 5), 6]", "[5,6]\n[5,6]\n"),
        ],
    )
}

/// #9181, row 1 extensions: multi-stage pipes after `.[]`/`.[]?` and commas directly inside any
/// collection answer per node for nested operand pipes and once over the list for empty tails.
#[test]
fn multi_stage_iterate_and_collection_commas_re_emit_as_yq_9181() -> Result<()> {
    check(
        INPUT,
        &[],
        &[
            ("[.a.x] | [.[] | . | {\"k\": (.zz | 5)}]", "[{\"k\":5}]\n"),
            (
                "[1, 2] | [.[] | . | {\"k\": (.zz | 5)}]",
                "[{\"k\":5},{\"k\":5}]\n",
            ),
            ("[1, 2] | [.[] | . + 0 | [(.zz | 5), 6]]", "[[5,6],[5,6]]\n"),
            (
                "[1, 2] | [.[] | select(. == 1) | {\"k\": (.zz | 5)}]",
                "[{\"k\":5}]\n",
            ),
            (
                "[1, {\"a\": 1}] | [.[] | .a | {\"k\": (.zz | 5)}]",
                "[{\"k\":5}]\n",
            ),
            (
                "[.a.x, 2] | [.[] | {\"k\": (.zz | 5)}]",
                "[{\"k\":5},{\"k\":5}]\n",
            ),
            (
                "[.a.x, .l[]] | [.[] | {\"k\": (.zz | 5)}]",
                "[{\"k\":5},{\"k\":5},{\"k\":5}]\n",
            ),
            ("1 | {\"a\": [(.zz | 5), 6]}", "{\"a\":[5,6]}\n"),
            ("1 | [(.zz | 5), [(.yy | 6), 7]]", "[5,[6,7]]\n"),
            (
                "[.l[]] | .[] | . | {\"k\": (.zz | 5)}",
                "{\"k\":5}\n{\"k\":5}\n",
            ),
            // Empty multi-stage tails after `.[]` still re-emit once over the whole list.
            ("[1, 2] | [.[] | .zz | {\"k\": (.yy | 5)}]", "[{\"k\":5}]\n"),
            (
                "[1, 2] | [.[] | select(. > 5) | {\"k\": (.zz | 5)}]",
                "[{\"k\":5}]\n",
            ),
            ("[1, 2] | [.[] | select(. > 5) | [(.zz | 5), 6]]", "[[]]\n"),
            (
                "[1, 2] | [.[] | select(. > 5) | (.yy // (.zz | 5))]",
                "[]\n",
            ),
            ("[1, 2] | [.[] | select(. > 5) | 1 | .zz | 5]", "[5]\n"),
            (
                "[1, 2] | [.[] | . + 0 | select(. > 0) | .zz | (5 + 1)]",
                "[6]\n",
            ),
            ("1 | {\"k\": (1 | . + 0 | .zz | 5)}", "{\"k\":5}\n"),
            ("[1, 2] | .[] | . + 0 | .zz | 5", "5\n"),
            ("[1, 2] | .[] | . + 0 | [(.zz | 5), 6]", "[5,6]\n[5,6]\n"),
            (
                "[[.a.x], []] | [.[] | .[] | {\"k\": (.zz | 5)}]",
                "[{\"k\":5}]\n",
            ),
            (
                "[[], []] | [.[] | .[] | {\"k\": (.zz | 5)}]",
                "[{\"k\":5}]\n",
            ),
            ("[.l[]] | .[] | .zz | 5", "5\n"),
        ],
    )
}

/// #9181, rows 4 and 5: empty-operand `+` guards (#9184) keep both shapes matching yq v4.53.3
/// across all three documents.
#[test]
fn empty_operand_add_in_nested_pipes_matches_yq_9181() -> Result<()> {
    check(
        THREE,
        &[],
        &[
            (
                "{\"k\": 1} | [(.nope | select(.zz) | ((true + (.a | \"s\" | select(. == 5))) // (null // {}))), [.a]]",
                "[[null]]\n[[null]]\n[[null]]\n",
            ),
            (
                "(.a.x // 3) | ((.yy | {\"w\": 2} | select(. == 5)) // (.a.zz | ((.a.zz | [.b[5]]) + ((select(.zz) | [7] | select(. == 5)) == .a.y))))",
                "",
            ),
        ],
    )
}

/// `succinctly jq` keeps jq 1.7.1's empty-stage semantics.
#[test]
fn jq_mode_stays_unchanged_9181() -> Result<()> {
    for (filter, input, expected) in [
        ("1 | [(empty | 5), 6]", "null\n", "[6]\n"),
        (
            "[1, 2] | [.[] | select(. > 5) | {\"k\": (empty | 5)}]",
            "null\n",
            "[]\n",
        ),
        (
            "[.a.x] | [.[] | . | {\"k\": (empty | 5)}]",
            "{\"a\":{\"x\":1}}\n",
            "[]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, input, &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
