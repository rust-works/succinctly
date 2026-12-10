//! #8052: a yq `map(f)` whose body reads path context (`key`, `path`, `parent`) ran a union in `f`
//! per member, where yq runs each branch over every member before the next (#2451 rule 1), and ran
//! an `as` body without the pipe's empty-stage rule (#6943), where yq builds a literal once per
//! binding even when a stage before it emptied the list. Each row is a live yq v4.53.3 capture
//! over the document below, with `-o=json -I0`.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "b: {x: 1, y: 2}\nc: [10, 20, 30]\n";

/// (filter, expected output).
const ROWS: &[(&str, &str)] = &[
    // The union, branch-major over the members.
    (
        r#".b | map(select(key == "y") | "a", key)"#,
        r#"["a","x","y"]"#,
    ),
    (r#".b | map(select(key == "y") | "a", 4)"#, r#"["a",4,4]"#),
    (r".b | map(key, .)", r#"["x","y",1,2]"#),
    (r".b | map(., key)", r#"[1,2,"x","y"]"#),
    (r".b | map(key, key)", r#"["x","y","x","y"]"#),
    (r".b | map(path, .)", r#"[["b","x"],["b","y"],1,2]"#),
    (r".b | map(parent | length, .)", r"[2,2,1,2]"),
    (r#".b | map(select(key == "y"), key)"#, r#"[2,"x","y"]"#),
    (r".b | map((key, .) | tostring)", r#"["x","y","1","2"]"#),
    (r".b | map(. as $v | $v, key)", r#"[1,2,"x","y"]"#),
    (r".c | map(path, key)", r#"[["c",0],["c",1],["c",2],0,1,2]"#),
    (
        r".b |= map(key, .)",
        r#"{"b":["x","y",1,2],"c":[10,20,30]}"#,
    ),
    // A branch that matched no member builds its literal once over the list.
    (
        r#".b | map((select(key == "zz") | 1), (select(key == "zz") | 2))"#,
        r"[1,2]",
    ),
    (
        r#".b | map((select(key == "x") | 1), (select(key == "zz") | 2))"#,
        r"[1,2]",
    ),
    (
        r#".b | map((select(key == "zz") | 1), key)"#,
        r#"[1,"x","y"]"#,
    ),
    (r#".b | map(select(key == "zz") | (1, key))"#, r"[1]"),
    (
        r#".b | map((select(key == "x") | select(. > 5) | 1), key)"#,
        r#"[1,"x","y"]"#,
    ),
    (
        r#".b | map((select(key == "x") | select(. > 5) | 1), (select(key == "q") | 2))"#,
        r"[1,2]",
    ),
    // A literal whose own prefix matched a member is not built again; a later one still is.
    (
        r#".b | map((select(key == "x") | 1 | select(. > 5)), key)"#,
        r#"["x","y"]"#,
    ),
    (
        r#".b | map((select(key == "x") | 1 | select(. > 5) | 2), key)"#,
        r#"[2,"x","y"]"#,
    ),
    (
        r#".b | map((select(key == "x") | 1 | select(. > 5)), (select(key == "q") | 2))"#,
        r"[2]",
    ),
    // An `as` body is a pipe of its own per binding: a literal after an emptied stage runs once.
    (r#".b | map(. as $v | select(key == "x") | 3)"#, r"[3,3]"),
    (r#".b | map(. as $v | select(key == "q") | 3)"#, r"[3,3]"),
    (
        r#".b | map(. as $v | select(key == "x") | 3, 4)"#,
        r"[3,3,4,4]",
    ),
    (r#"[.b[] | . as $v | select(key == "x") | 3]"#, r"[3,3]"),
    (
        r#".b | map((. as $v | select(key == "q") | 3) | tostring)"#,
        r#"["3","3"]"#,
    ),
    // A source with no output runs the body once with the variable unset (#4139), as a pipe too.
    (
        r#".b | map(select(false) as $v | select(key == "q") | 3)"#,
        r"[3,3]",
    ),
    (
        r#".c | map(. as $v | select(key == 1) | "k")"#,
        r#"["k","k","k"]"#,
    ),
    // Controls that already agreed: a union inside the `as` body, a body with no literal after
    // its empty stage, a union after a step that keeps one position, and a union of no path read.
    (r".b | map(. as $v | ($v, key))", r#"[1,"x",2,"y"]"#),
    (
        r#".b | map(. as $v | select(key == "x") | key)"#,
        r#"["x"]"#,
    ),
    (r"[.c[1:] | (key, .)]", r#"["c",[20,30]]"#),
    (r".b | [.x, .y | (key, .)]", r#"[1,"y",2]"#),
    (r"[.b[] | (key, .)]", r#"["x","y",1,2]"#),
    (r".b | [.[] | (key, 1)]", r#"["x","y",1,1]"#),
];

#[test]
fn test_path_reading_map_body_runs_a_union_over_the_members_and_an_as_body_as_a_pipe_8052(
) -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (format!("{expected}\n").as_str(), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// (filter, yq's message) for a pipe that stops on an `error`: a branch that matched no member raises
/// the `error` it builds over the empty list, where it used to answer nothing, and an `error` in an
/// `as` body, after it, or in the stages before a union ends the run as yq's does.
const ERRORS: &[(&str, &str)] = &[
    (r#".b | map((select(key == "zz") | error("e")), key)"#, "e"),
    (
        r#".b | map((select(key == "q") | error("e")), (key, .))"#,
        "e",
    ),
    (
        r#".b | map(. as $v | select(key == "q") | error("e"))"#,
        "e",
    ),
    (
        r#".b | map((. as $v | select(key == "q") | 3) | error("e"))"#,
        "e",
    ),
    (r".b | map(error(key) | (key, .))", "x"),
];

#[test]
fn test_path_reading_map_errors_stop_the_run_as_yqs_do_8052() -> Result<()> {
    for (filter, message) in ERRORS {
        let got = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            ("", format!("Error: {message}\n").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}
