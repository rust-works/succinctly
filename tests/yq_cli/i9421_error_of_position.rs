//! #9421: an `error` of a position after an empty stage, collected in an update's filter, raises
//! `aborted`. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#;

#[test]
fn a_collected_error_of_a_position_after_an_empty_stage_aborts_9421() -> Result<()> {
    for filter in [
        ".a |= [select(false) | error(path)]",
        ".a.n |= [select(false) | error(path)]",
        ".a |= [select(false) | error(key)]",
        ".a |= [select(false) | error(key) | 1]",
        ".a |= ([select(false) | error(parent)], 1)",
        ".a |= [select(false) | error(parent(1))]",
        ".l[] |= [select(. == 9) | error(path)]",
        r#".a |= {"x": [select(false) | error(path)]}"#,
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: aborted", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// The right side's later `.` is dropped (#9646), so the collect an empty stage left is written.
#[test]
fn a_with_right_side_of_a_comma_writes_the_reemitted_collect_9421() -> Result<()> {
    let filter = "with(.l; . = ((select(false) | [1]), .))";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.trim_end(), code),
        (r#"{"a":{"n":1,"o":{"p":2}},"l":[]}"#, 0),
        "{stderr}"
    );
    Ok(())
}
