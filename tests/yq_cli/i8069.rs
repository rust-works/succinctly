//! #8069: a `map` body with a binding stage (`.a | . as $x | [$x]`) is answered over the list of
//! members, as yq's `mapOperator` runs it (#8044), and the list walk's closing `map(.)` over the
//! array its collect built now hands that array back instead of writing it out and indexing it
//! again. The answers are unchanged; these rows pin them through that route.
//!
//! Every row was captured from yq v4.53.3, as `yq -o=json -I=0 FILTER` unless it says otherwise.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o", "json", "-I0"];

fn assert_rows(flags: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, input, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} on {input:?}"
        );
    }
    Ok(())
}

const SCALARS: &str = "[5, 6]\n";
const MIXED: &str = "[{\"a\": 1}, 5]\n";
const MAPPINGS: &str = "[{\"a\": 1}, {\"a\": 2}]\n";

/// The issue's gate: over scalar members the binding sees one empty context list.
#[test]
fn binding_body_over_the_list_8069() -> Result<()> {
    let filter = "map(.a | . as $x | [$x])";
    assert_rows(
        JSON,
        &[
            (filter, SCALARS, "[[]]\n"),
            (filter, MIXED, "[[1]]\n"),
            (filter, MAPPINGS, "[[1],[2]]\n"),
        ],
    )
}

/// Other bodies the walk answers, and stages after the `map`.
#[test]
fn walked_bodies_and_later_stages_8069() -> Result<()> {
    assert_rows(
        JSON,
        &[
            ("map(.a | [.])", SCALARS, "[[]]\n"),
            ("map(.a | [.])", MIXED, "[[1]]\n"),
            ("map(.a | [.])", MAPPINGS, "[[1],[2]]\n"),
            ("map(.a | . as $x | {\"k\": $x})", SCALARS, "[]\n"),
            (
                "map(.a | . as $x | {\"k\": $x})",
                MAPPINGS,
                "[{\"k\":1},{\"k\":2}]\n",
            ),
            ("map(.a | . as $x | ($x, 1))", SCALARS, "[1]\n"),
            ("map(.a | . as $x | ($x, 1))", MAPPINGS, "[1,1,2,1]\n"),
            ("map(.a | . as $x | [$x]) | map(.)", SCALARS, "[[]]\n"),
            ("map(.a | . as $x | [$x]) | map(.)", MAPPINGS, "[[1],[2]]\n"),
            // An enclosing binding keeps the bridge (the embed table is live there).
            (". as $r | map(.a | . as $x | [$x])", SCALARS, "[[]]\n"),
            (". as $r | map(.a | . as $x | [$x])", MIXED, "[[1]]\n"),
            (
                ". as $r | map(.a | . as $x | [$x])",
                MAPPINGS,
                "[[1],[2]]\n",
            ),
        ],
    )
}

/// The members keep their spelling and their comments in YAML output (`yq FILTER`).
#[test]
fn members_keep_their_spelling_8069() -> Result<()> {
    let spelled =
        "- a: 0x10\n- a: ~\n- a: yes\n- a: 1e3\n- a: .inf\n- a: +5\n- a: 0o17\n- a: 1_000\n";
    let commented = "# head\n- a: 1 # one\n  b: k\n# mid\n- a: 2\n  b: l # two\n";
    assert_rows(
        &[],
        &[
            (
                "map(.a | . as $x | $x)",
                spelled,
                "- 0x10\n- ~\n- yes\n- 1e3\n- .inf\n- +5\n- 0o17\n- 1_000\n",
            ),
            ("map(.a | . as $x | $x)", commented, "- 1 # one\n- 2\n"),
            ("map(.a | . as $x | [$x] | length)", commented, "- 1\n- 1\n"),
            (
                "map(.a | . as $x | [$x] | map(.)) | .[0]",
                "[{a: 1, b: x}, {a: 2}]\n",
                "- 1\n",
            ),
        ],
    )
}
