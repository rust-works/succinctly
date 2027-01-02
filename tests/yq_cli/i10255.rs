//! #10255: a variable with no value (its `as` source yielded nothing, or no `as` binds it) is an
//! empty operand of an object construction, so yq drops the pairs up to it and keeps the rest.
//! succinctly took the variable for a value and printed nothing. Every expected output was captured
//! from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "l: [1, 2]\nn: 3\nz: null\n";

fn check(rows: &[(&str, &[&str])]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!((lines.as_slice(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn an_object_keeps_what_follows_a_variable_with_no_value_10255() -> Result<()> {
    check(&[
        (r#".def as $v | {"k": $v, "w": 1}"#, &[r#"{"w":1}"#]),
        (r#".n.q as $v | {"k": $v, "w": 1}"#, &[r#"{"w":1}"#]),
        (
            r#"(.l[] | select(. > 9)) as $v | {"k": $v, "w": 1}"#,
            &[r#"{"w":1}"#],
        ),
        (r#"{"k": $nope, "w": 1}"#, &[r#"{"w":1}"#]),
        (r#".def as $v | {"a": 1, "k": $v, "w": 1}"#, &[r#"{"w":1}"#]),
        (r#".def as $v | {$v: 2, "w": 1}"#, &[r#"{"w":1}"#]),
        (
            r#".def as $v | {"k": ($v | length), "w": 1}"#,
            &[r#"{"w":1}"#],
        ),
        (r#".def as $v | {"k": ($v * 2), "w": 1}"#, &[r#"{"w":1}"#]),
        (r#".def as $v | {"k": {"a": $v}, "w": 1}"#, &[r#"{"w":1}"#]),
        (
            r#".def as $v | {"k": {"a": $v, "b": 3}, "w": 1}"#,
            &[r#"{"k":{"b":3},"w":1}"#],
        ),
        (
            r#".def as $v | {"k": $v, "w": .l[]}"#,
            &[r#"{"w":1}"#, r#"{"w":2}"#],
        ),
        (
            r#"[.def as $v | .l[] | {"k": $v, "w": .}]"#,
            &[r#"[{"w":1},{"w":2}]"#],
        ),
        (
            r#".def as $v | .l | map({"k": $v, "w": .})"#,
            &[r#"[{"w":1},{"w":2}]"#],
        ),
        (
            r#".def as $v | .l |= map({"k": $v, "w": .})"#,
            &[r#"{"l":[{"w":1},{"w":2}],"n":3,"z":null}"#],
        ),
        (
            r#".def as $v | .l[] |= {"k": $v, "w": .}"#,
            &[r#"{"l":[{"w":1},{"w":2}],"n":3,"z":null}"#],
        ),
        (
            r#".def as $v | .x = {"k": $v, "w": 1}"#,
            &[r#"{"l":[1,2],"n":3,"z":null,"x":{"w":1}}"#],
        ),
        (
            r#".def as $v | {"k": $v, "w": 1} * {"k": 2}"#,
            &[r#"{"w":1,"k":2}"#],
        ),
        (
            r#".def as $v | .l[] as $i ireduce ({}; . + {"k": $v, "w": $i})"#,
            &[r#"{"w":2}"#],
        ),
    ])
}

#[test]
fn the_other_operands_and_bound_variables_are_as_before_10255() -> Result<()> {
    check(&[
        (r#".def as $v | {"w": 1, "k": $v}"#, &[]),
        (r#".def as $v | {"k": $v}"#, &[]),
        (
            r#".def as $v | {"k": [$v], "w": 1}"#,
            &[r#"{"k":[],"w":1}"#],
        ),
        (
            r#".def as $v | {"k": ($v // 7), "w": 1}"#,
            &[r#"{"k":7,"w":1}"#],
        ),
        (
            r#".def as $v | {"k": (5, $v), "w": 1}"#,
            &[r#"{"k":5,"w":1}"#],
        ),
        (
            r#".def as $v | {"k": "a\($v)b", "w": 1}"#,
            &[r#"{"k":"ab","w":1}"#],
        ),
        (r#".z as $v | {"k": $v, "w": 1}"#, &[r#"{"k":null,"w":1}"#]),
        (r#".n as $v | {"k": $v, "w": 1}"#, &[r#"{"k":3,"w":1}"#]),
        (
            r#".l[] as $v | {"k": $v, "w": 1}"#,
            &[r#"{"k":1,"w":1}"#, r#"{"k":2,"w":1}"#],
        ),
    ])
}
