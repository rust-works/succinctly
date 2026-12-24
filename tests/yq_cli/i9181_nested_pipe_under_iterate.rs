//! #9181, row 1: a pipe nested in the one stage after `.[]` or `.[]?` answers yq's empty-stage rule
//! (#6943) for each node, over a computed value as over the document: `[.a.x] | [.[]? | {"k": (.zz
//! | 5)}]` was `[]`. #9128 answered it only in a program with no iteration. Every row was captured
//! from yq v4.53.3 as `yq -o=json -I=0`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const INPUT: &str = "a: {x: 1, y: 2}\nm: [{z: 1}, {q: 2}, {zz: 3}]\nl: [1, 2]\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_pipe_nested_in_the_stage_after_an_iteration_answers_per_node_9181() -> Result<()> {
    check(&[
        (r#"[.a.x] | [.[]? | {"k": (.zz | 5)}]"#, "[{\"k\":5}]\n"),
        (r#"[.a.x] | [.[] | {"k": (.zz | 5)}]"#, "[{\"k\":5}]\n"),
        (
            r#"[.l[]] | [.[]? | {"k": (.zz | 5)}]"#,
            "[{\"k\":5},{\"k\":5}]\n",
        ),
        (r#"[.a.x] | .[]? | {"k": (.zz | 5)}"#, "{\"k\":5}\n"),
        ("[.a.x + 0] | .[] | [(.zz | 5), 6]", "[5,6]\n"),
        (
            r#"[.m[]] | [.[] | "a\((select(.zz) | 5))"]"#,
            "[\"a5\",\"a5\",\"a5\"]\n",
        ),
        (
            r#"[.l[]] | [.[] | {"k": (.zz | [7])}]"#,
            "[{\"k\":[]},{\"k\":[]}]\n",
        ),
        (
            r#"[.a.x] | [.[]] | [.[] | {"k": (.zz | 5)}]"#,
            "[{\"k\":5}]\n",
        ),
    ])
}

/// yq's `|` binds tighter than `and` and `or`, so an unparenthesised one holds the iteration in its
/// left operand and answers once for the whole list; a parenthesised one is the stage after the
/// iteration, and answers per node.
#[test]
fn an_and_or_after_an_iteration_answers_as_it_binds_9181() -> Result<()> {
    check(&[
        (".m[] | (.name | length | .k | 1) or false", "true\n"),
        (".m[] | (.z + \"x\" | .k | 1) or false", "true\n"),
        (
            ".m[] | ((.name | length | .k | 1) or false)",
            "true\ntrue\ntrue\n",
        ),
        (
            "[.l[]] | [.[] | ((null | .d | 5) and true)]",
            "[true,true]\n",
        ),
        (".l | [.[] | (null | .d | 5) and true]", "[true]\n"),
        (".l[] | ((null | .d | 5) or false) == true", "true\ntrue\n"),
        (
            r#"[.l[]] | [.[] | {"k": ((.zz | 5) or false)}]"#,
            "[{\"k\":true},{\"k\":true}]\n",
        ),
    ])
}

/// What reads the empty context stays empty, and a stage of the pipe itself is asked once for the
/// whole list, not once per node.
#[test]
fn a_flat_pipe_after_an_iteration_is_still_asked_once_9181() -> Result<()> {
    check(&[
        (r#"[.a.x] | [.[] | {"k": .zz}]"#, "[]\n"),
        ("[.l[]] | .[] | [(.zz | . + 1), 6]", "[6]\n[6]\n"),
        ("[.l[]] | [.[] | .zz | 5]", "[5]\n"),
        ("[.a.x] | [.[] | (.zz | 5)]", "[5]\n"),
        (r#"[[.a.x], []] | [.[] | .[] | {"k": 5}]"#, "[{\"k\":5}]\n"),
        (
            r#"[.a.x] | [{"p": .[]} | {"k": (.zz | 5)}]"#,
            "[{\"k\":5}]\n",
        ),
    ])
}
