//! #9093: a metadata getter written with empty parentheses (`style()`, `tag()`, `anchor()`,
//! `alias()`, `line_comment()`, `head_comment()`, `foot_comment()`) is an ordinary term to yq, so
//! assigning to it selects no node and answers the context unchanged. Without the parentheses
//! (`.a | style = "flow"`) yq refuses the line, and so does succinctly. succinctly refused both.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a:\n  b:\n    c: x\nd: [1, 2]\n";

const GETTERS: [&str; 7] = [
    "style",
    "tag",
    "anchor",
    "alias",
    "line_comment",
    "head_comment",
    "foot_comment",
];

fn answers(filter: &str, expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    Ok(())
}

#[test]
fn an_assignment_to_a_getter_with_empty_parentheses_changes_nothing_9093() -> Result<()> {
    for getter in GETTERS {
        // `= "x"` and `|= "x"`, at the root and after a pipe.
        answers(&format!("{getter}()=\"x\""), DOC)?;
        answers(&format!("{getter}() = \"x\""), DOC)?;
        answers(&format!("{getter}( ) |= \"x\""), DOC)?;
        answers(&format!(".a | {getter}()=\"x\""), "b:\n  c: x\n")?;
        answers(&format!(".a | {getter}() |= \"x\" | ."), "b:\n  c: x\n")?;
        answers(&format!(".a | {getter}() = .b"), "b:\n  c: x\n")?;
        answers(&format!(".a | ({getter}())=\"x\""), "b:\n  c: x\n")?;
        answers(&format!("with(.a; {getter}()=\"x\")"), DOC)?;
        // The getter still reads what the assignment left.
        answers(
            &format!(".a | {getter}()=\"x\" | {getter}"),
            if getter == "tag" { "!!map\n" } else { "\n" },
        )?;
    }
    Ok(())
}

#[test]
fn an_assignment_to_a_getter_without_parentheses_stays_refused_9093() -> Result<()> {
    for getter in GETTERS {
        for filter in [
            format!(".a | {getter} = \"x\""),
            format!(".a | {getter} |= \"x\""),
        ] {
            let (stdout, code) = run_yq_stdin(&filter, DOC, &[])?;
            assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        }
    }
    Ok(())
}

/// The getter written with `()` is still the getter wherever it is not assigned to: the rewrite
/// that makes `style()="x"` a no-op must not reach `del`, a construction or a fold.
#[test]
fn a_getter_with_empty_parentheses_is_still_read_outside_an_assignment_9093() -> Result<()> {
    for (getter, in_fold, of_map) in [
        ("style", "[\"\",\"\"]", "\"\""),
        ("tag", "[\"!!int\",\"!!int\"]", "\"!!map\""),
        ("anchor", "[\"\",\"\"]", "\"\""),
        ("alias", "[\"1\",\"2\"]", "\"\""),
        ("line_comment", "[\"\",\"\"]", "\"\""),
        ("head_comment", "[\"\",\"\"]", "\"\""),
        ("foot_comment", "[\"\",\"\"]", "\"\""),
    ] {
        for (filter, expected) in [
            (
                format!("del(.a | {getter}())"),
                "{\"d\":[1,2]}\n".to_string(),
            ),
            (format!("del(.a | {getter})"), "{\"d\":[1,2]}\n".to_string()),
            (
                format!(".d[] as $i ireduce ([]; . + [$i | {getter}()])"),
                format!("{in_fold}\n"),
            ),
            (format!("[.a | {getter}()]"), format!("[{of_map}]\n")),
            (format!(".a | {getter}()"), format!("{of_map}\n")),
        ] {
            let (stdout, code) = run_yq_stdin(&filter, DOC, &["-o=json", "-I=0"])?;
            assert_eq!((stdout.as_str(), code), (expected.as_str(), 0), "{filter}");
        }
    }
    Ok(())
}
