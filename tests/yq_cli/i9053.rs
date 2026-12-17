//! A yq-mode pipe that writes before the stage that raises reports the earliest stage's error
//! (#9053). yq runs each stage over all of its inputs before the next one starts, so over
//! `a: [1, {}]`, `.x = 1 | .a[] | . * 2 | error("late")` stops at `. * 2` on `{}`. succinctly runs
//! each input through the whole pipe, and its second run that finds the earliest error stopped at
//! the write, so it reported `late`. A value write and `del` now run again there, over a
//! document without aliases. Captured from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const MULTIPLY: &str = "Error: cannot multiply !!map with !!int\n";

#[test]
fn a_write_before_the_raising_stage_reports_the_earliest_error_9053() -> Result<()> {
    for filter in [
        ".x = 1 | .a[] | . * 2 | error(\"late\")",
        ".x |= 1 | .a[] | . * 2 | error(\"late\")",
        ".a[0] += 1 | .a[] | . * 2 | error(\"late\")",
        ".x = 1 | .y = 2 | .a[] | . * 2 | error(\"late\")",
        ".a[] | .z = 1 | . * 2 | error(\"late\")",
        ".x = 1 | .a[] | . * 2 | length",
        "del(.q) | .a[] | . * 2 | error(\"late\")",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "a: [1, {}]\n", &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("", MULTIPLY, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// The second run leaves no trace: a write before a stage that raises nothing still prints once,
/// and the write's value is the first run's.
#[test]
fn a_write_before_a_stage_that_raises_nothing_prints_as_before_9053() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".x = 1 | .a[] | select(tag == \"!!int\") | . * 2",
        "a: [1, {}]\n",
        &[],
    )?;
    assert_eq!((out.as_str(), err.as_str(), code), ("2\n", "", 0));
    Ok(())
}
