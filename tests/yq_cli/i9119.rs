//! #9119: a `del()` target that reads metadata of its input itself (`(. | line)`, a bare `tag`)
//! is, for an input that has a parent (#9057), that input's slot in the parent: yq deletes nothing
//! from the value passed on for it and stops nothing, so the batch's other targets still pad in
//! order. succinctly took such a batch through the resolver, which does not pad before it deletes:
//! `.a | del(.x[2], (. | line), .c)` left `x: [1]` where yq leaves `x: [1, null]`. Every row was
//! captured from yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: {x: [1], c: 9}\n";

/// Each row is `(filter, yq's output)` over `input`.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_reader_of_the_input_does_not_stop_the_padding_9119() -> Result<()> {
    // The issue's row, then each reader, a bare reader, a chain of readers and a nested comma.
    check(
        DOC,
        &[
            (".a | del(.x[2], (. | line), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (. | tag), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (. | column), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (. | style), .c)", r#"{"x":[1,null]}"#),
            (
                ".a | del(.x[2], (. | head_comment), .c)",
                r#"{"x":[1,null]}"#,
            ),
            (".a | del(.x[2], (. | path), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (. | filename), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], line, .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (line), .c)", r#"{"x":[1,null]}"#),
            (
                ".a | del(.x[2], (. | line | line), .c)",
                r#"{"x":[1,null]}"#,
            ),
            (".a | del(.x[2], (. | . | tag), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (. | key | line), .c)", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], ((. | line), .c))", r#"{"x":[1,null]}"#),
            (".a | del(.x[2], (. | line))", r#"{"x":[1,null],"c":9}"#),
            (".a | del(.x[2], (. | line), .c) | .x | length", "2"),
            (".a.x | del(.[2], (. | line))", "[1,null]"),
        ],
    )
}

#[test]
fn test_a_reader_of_the_input_pads_per_node_and_through_an_alias_9119() -> Result<()> {
    check(
        "a: [{x: [1], c: 9}, {x: [], c: 8}]\n",
        &[
            (
                ".a[] | del(.x[2], (. | line), .c)",
                "{\"x\":[1,null]}\n{\"x\":[null,null]}",
            ),
            (".a[0] | del(.x[2], (. | line), .c)", r#"{"x":[1,null]}"#),
        ],
    )?;
    check(
        "b: &x {p: [1], q: 2}\nc: *x\n",
        &[
            (".c | del(.p[2], (. | line), .q)", r#"{"p":[1,null]}"#),
            (".b | del(.p[2], (. | line), .q)", r#"{"p":[1,null]}"#),
            (".c | del(.p[2], line)", r#"{"p":[1,null],"q":2}"#),
            (".c | del((. | anchor), .q)", r#"{"p":[1]}"#),
        ],
    )
}
