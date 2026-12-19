//! #9161: a variable an `as` binds inside an update's filter is a value in yq whatever its
//! source, so a stage after an empty one that reads it re-emits (`.a.x |= (. as $v | (.zz | $v +
//! 10))` writes `11`). The empty-stage rule (#6943) counted the binding of `.` itself as unbound,
//! because substitution keeps it as the same snapshot a `file_index` or `path` read resolves to
//! (#7154), which does answer nothing there. Every row was captured from yq v4.53.3 as
//! `yq -o=json -I=0`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// The issue's input.
const AX: &str = "a: {x: 1, y: 2}\n";

/// Over `a: 1`, `l: [1, 2]`, `m: {p: 1}`.
const ROOT: &str = "a: 1\nl: [1, 2]\nm: {p: 1}\n";

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_variable_bound_in_an_update_is_a_value_after_an_empty_stage_9161() -> Result<()> {
    check(
        AX,
        &[
            (
                ".a.x |= (. as $v | (.zz | $v + 10))",
                "{\"a\":{\"x\":11,\"y\":2}}\n",
            ),
            (
                ".a.x |= (. as $v | (.zz | $v + 10) // 0)",
                "{\"a\":{\"x\":11,\"y\":2}}\n",
            ),
            (
                ".a.x |= (. as $v | [(.zz | $v + 10)])",
                "{\"a\":{\"x\":[11],\"y\":2}}\n",
            ),
            (
                ".a.x |= (. as $v | (.zz | {\"k\": $v}))",
                "{\"a\":{\"x\":{\"k\":1},\"y\":2}}\n",
            ),
            (
                ".a.x |= (. as $v | (.zz | \"s\\($v)\"))",
                "{\"a\":{\"x\":\"s1\",\"y\":2}}\n",
            ),
            (
                ".a.x |= (. as $v | 5 as $w | (.zz | $v + $w))",
                "{\"a\":{\"x\":6,\"y\":2}}\n",
            ),
        ],
    )
}

#[test]
fn a_variable_bound_to_the_context_is_a_value_after_an_empty_stage_9161() -> Result<()> {
    check(
        ROOT,
        &[
            (". as $v | select(false) | {\"k\": $v.a}", "{\"k\":1}\n"),
            (". as $v | select(false) | ($v.a + 1)", "2\n"),
            (". as $v | (.zz | $v.a + 1)", "2\n"),
            (
                ".a |= (. as $v | select(false) | $v + 1)",
                "{\"a\":2,\"l\":[1,2],\"m\":{\"p\":1}}\n",
            ),
            (
                ".m |= (. as $v | (.zz | {\"k\": $v}))",
                "{\"a\":1,\"l\":[1,2],\"m\":{\"k\":{\"p\":1}}}\n",
            ),
            (
                ".l[] |= (. as $v | (.zz | $v * 2))",
                "{\"a\":1,\"l\":[2,4],\"m\":{\"p\":1}}\n",
            ),
        ],
    )
}

#[test]
fn a_collection_written_after_the_empty_stage_stays_empty_9161() -> Result<()> {
    check(ROOT, &[(". as $v | select(false) | [$v.a]", "[]\n")])
}

#[test]
fn a_binding_that_reads_no_variable_answers_as_before_9161() -> Result<()> {
    check(
        AX,
        &[
            (
                ".a.x |= (. as $v | (.zz | 5))",
                "{\"a\":{\"x\":5,\"y\":2}}\n",
            ),
            (".a.x |= (.zz as $v | $v)", "{\"a\":{\"x\":1,\"y\":2}}\n"),
        ],
    )
}
