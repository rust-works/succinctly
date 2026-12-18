//! #9128: yq's empty-stage rule (#6943) for a pipe nested as an operand outside a write. A stage
//! after a stage that matched nothing still runs once, whatever holds the pipe: `//`, a collection,
//! an object value, an interpolation, a comparison. #9089 and #9116 answered it inside a write's
//! right side and an update's filter; a plain read lost it where the nested pipe ran over a computed
//! value (`1 | (.yy // (.zz | 5))` printed nothing). Every row was captured from yq v4.53.3, as
//! `yq -o=json -I=0 FILTER` on `a: {x: 1, y: 2}`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const INPUT: &str = "a: {x: 1, y: 2}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_rows(rows: &[(&str, &str)], extra: &[&str]) -> Result<()> {
    let args: Vec<&str> = JSON.iter().chain(extra).copied().collect();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_pipe_nested_as_an_operand_re_emits_after_an_empty_stage_9128() -> Result<()> {
    assert_rows(
        &[
            (".a.x + 0 | (.yy // (.zz | 5))", "5\n"),
            (".a.x + 0 | ((.zz | 5) // 9)", "5\n"),
            (".a.x + 0 | [(.zz | 5), 6]", "[5,6]\n"),
            (".a.x + 0 | {\"k\": (.zz | 5)}", "{\"k\":5}\n"),
            (
                ".a.x + 0 | {\"k\": (.zz | 5), \"j\": 1}",
                "{\"k\":5,\"j\":1}\n",
            ),
            ("1 | (.yy // (.zz | 5))", "5\n"),
            ("1 | [(.zz | 5), 6]", "[5,6]\n"),
            (".a.x * 2 | ((.zz | 5) == 5)", "true\n"),
            (".a.x + 0 | \"a\\((.zz | 5))\"", "\"a5\"\n"),
            (".a.x + 0 | (.zz | 5) // (.zz | 6)", "5\n"),
            (
                ".a.x + 0 | {\"k\": (.zz | select(false) | 5)}",
                "{\"k\":5}\n",
            ),
            (".a.x + 0 | ((.zz | .yy | 5) // 0)", "5\n"),
            // The cursor route answered these already.
            (".a.x | (.yy // (.zz | 5))", "5\n"),
            ("1 | ((.zz | 5), 6)", "5\n6\n"),
        ],
        &[],
    )
}

/// A stage that reads the empty context answers nothing, and a pipe whose last stage does not
/// re-emit keeps its answer.
#[test]
fn a_stage_that_reads_the_empty_context_stays_empty_9128() -> Result<()> {
    assert_rows(
        &[
            (".a.x + 0 | [(.zz | . + 1), 6]", "[6]\n"),
            (".a.x + 0 | ((.zz | select(false)) // 3)", "3\n"),
            (".a.x + 0 | [(.zz | select(false)), 6]", "[6]\n"),
        ],
        &[],
    )
}

/// A program that holds a loop keeps the reading it had: a body that re-emits after its own
/// `select` empties would call itself again and never stop.
#[test]
fn a_loop_in_the_program_still_stops_9128() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "{\"n\": 0} | [recurse((.n + 1) as $m | select($m < 3) | {\"n\": $m}) | .n]",
        INPUT,
        &["-o=json", "-I=0", "--jq-extensions"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[0,1,2]\n", "", 0)
    );
    Ok(())
}
