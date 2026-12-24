//! #9421: an `error` of a position after an empty stage, collected in an update's filter, raises
//! `aborted` with a later stage that builds a value of its own too. Every row was captured from yq
//! v4.53.3 unless it says otherwise.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#;

fn raises(filter: &str, message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter}"
    );
    Ok(())
}

fn writes(filter: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.trim_end(), stderr.as_str(), code),
        (expected, "", 0),
        "{filter}"
    );
    Ok(())
}

#[test]
fn a_later_value_does_not_hide_the_error_9421() -> Result<()> {
    for filter in [
        ".a |= [select(false) | error(key) | 1]",
        ".a |= [select(false) | error(path) | 1]",
        ".a |= [select(false) | error(parent(1)) | 1 | . + 1]",
        ".a |= ([select(false) | error(parent) | 1], 3)",
        r#".a |= {"x": [select(false) | error(key) | "s"]}"#,
        "with(.a; . |= [select(false) | error(key) | 1])",
        ".l[] |= [select(. == 9) | error(key) | 1]",
        ".a |= (1 as $v | [select(false) | error(key) | 1])",
    ] {
        raises(filter, "aborted")?;
    }
    Ok(())
}

/// The `error` a node reaches raises its own message, the last target's first.
#[test]
fn an_error_that_is_reached_raises_its_message_9421() -> Result<()> {
    raises(".a |= [select(true) | error(key) | 1]", "a")?;
    raises(".l[] |= [select(. == 4) | error(key) | 1]", "1")
}

#[test]
fn a_collect_with_no_such_error_is_written_9421() -> Result<()> {
    writes(".a |= [select(false) | key | 1]", r#"{"a":[1],"l":[3,4]}"#)?;
    // yq never reads the right side of `=` whose target is a no-op.
    writes(
        "with(.a; .n.x = [select(false) | error(key) | 1])",
        r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#,
    )
}

/// Recorded in limitations.md: yq raises `aborted` for each of these.
#[test]
fn the_recorded_shapes_still_write_9421() -> Result<()> {
    for filter in [
        "with(.a; . = [select(false) | error(key) | 1])",
        ".a |= [select(false) | (error(key) | 1)]",
    ] {
        writes(filter, r#"{"a":[1],"l":[3,4]}"#)?;
    }
    Ok(())
}
