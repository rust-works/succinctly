//! #9058: yq gives the value most operators build the parent of their left operand, so a
//! `del(.)` of it passes it on, as after plain navigation (#9057). An owned value here carries no
//! parent, so `.b | . + 1 | del(.)` printed nothing, and `-i` emptied the file. Every expected
//! output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: {x: 1, y: 2}\nb: 2\ns: [10, 20]\nt: \"a b\"\n";

/// Runs each `filter -> output` row over [`DOC`] with compact JSON output. A row's output lines
/// are joined with a space, and an empty one means nothing was printed.
fn answers(rows: &str) -> Result<()> {
    for row in rows.lines().map(str::trim).filter(|row| !row.is_empty()) {
        let (filter, expected) = row.rsplit_once(" ->").unwrap();
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        let printed = stdout.lines().collect::<Vec<_>>().join(" ");
        assert_eq!((printed.as_str(), code), (expected.trim(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_computed_value_passes_on_9058() -> Result<()> {
    answers(
        r#"
        .b | . + 1 | del(.) -> 3
        .b | . - 1 | del(.) -> 1
        .b | . * 2 | del(.) -> 4
        .b | tostring | del(.) -> "2"
        .b | . == 2 | del(.) -> true
        .b | . or false | del(.) -> true
        .b | not | del(.) -> false
        .b | length | del(.) -> 1
        .b | type | del(.) -> "!!int"
        .b | key | del(.) -> "b"
        .b | . // 5 | del(.) -> 2
        .b | . + 1 | del(.) | . + 1 -> 4
        .t | split(" ") | del(.) -> ["a","b"]
        .t | upcase | del(.) -> "A B"
        .t | @base64 | del(.) -> "YSBi"
        .s | reverse | del(.) -> [20,10]
        .s | . + [1] | del(.) -> [10,20,1]
        .s | join(",") | del(.) -> "10,20"
        .s[] | . + 1 | del(.) -> 11 21
        .s | .[1:] | del(.) -> [20]
        .s[1:] | del(.) -> [20]
        .a | {"k": .x} | .k | del(.) -> 1
        .a | to_entries | del(.) -> [{"key":"x","value":1},{"key":"y","value":2}]
        .a | pick(["x"]) | del(.) -> {"x":1}
        .nope | del(.) -> null
        .nope | . + 1 | del(.) -> 1
        .a.nope | del(.) | key -> "nope"
        .a | del(.x) | del(.) -> {"y":2}
        .a | .x = 9 | del(.) -> {"x":9,"y":2}
        .a | .k = (del(.) | .x) -> {"x":1,"y":2,"k":1}
        .s | map(. + 1 | del(.)) -> [11,21]
        .b | {"k": (. + 1 | del(.))} -> {"k":3}
        .b | . // .nope | del(.) -> 2
        .a.x | . // .b | del(.) -> 1
        .a | map_values(. + 1) | del(.) -> {"x":2,"y":3}
        .a | .x line_comment = "c" | del(.) -> {"x":1,"y":2}
        .s | .[(0)] | . + 1 | del(.) -> 11
        .a.x | . as $v | . + 1 | del(.) -> 2
        .b | (., . + 1) | del(.) -> 2 3
        .b | @json | del(.) -> "2"
        .b | . + 1 | del((.)) -> 3
        .b | length + 1 | del(.) -> 2
        .b | tostring + "x" | del(.) -> "2x"
        .b | (. or false) == true | del(.) -> true
        "#,
    )
}

/// A value with no parent in yq still leaves the stream.
#[test]
fn a_parentless_value_still_goes_9058() -> Result<()> {
    answers(
        r#"
        . | del(.) ->
        1 | del(.) ->
        1 + .b | del(.) ->
        .nope + 1 | del(.) ->
        .nope != 1 | del(.) ->
        (.s[] | select(. > 99)) + 1 | del(.) ->
        .b | (select(. > 9) + 1) | del(.) ->
        (.nope + 1 | del(.)) // "d" -> "d"
        .z = (.nope + 1 | del(.)) -> {"a":{"x":1,"y":2},"b":2,"s":[10,20],"t":"a b","z":null}
        .b | -1 * . | del(.) ->
        .b | 5 | del(.) ->
        .b | "x" | del(.) ->
        .b | {"k": .} | del(.) ->
        .b | . as $v | 1 | del(.) ->
        .nope // 5 | del(.) ->
        .a | keys | del(.) ->
        .a | map(. + 1) | del(.) ->
        [.a] | length | del(.) ->
        "#,
    )
}

/// The node a `|=` updates is the one a `del(.)` removes; one navigated to from it is not.
#[test]
fn an_update_keeps_its_own_target_rule_9058() -> Result<()> {
    answers(
        r#"
        .a |= del(.) -> {"b":2,"s":[10,20],"t":"a b"}
        .a |= (. | del(.)) -> {"b":2,"s":[10,20],"t":"a b"}
        .a |= (del(.x) | del(.)) -> {"b":2,"s":[10,20],"t":"a b"}
        .a |= (.x | del(.)) -> {"a":1,"b":2,"s":[10,20],"t":"a b"}
        .a |= (.x | . + 1 | del(.)) -> {"a":2,"b":2,"s":[10,20],"t":"a b"}
        .a |= (.nope | del(.)) -> {"a":null,"b":2,"s":[10,20],"t":"a b"}
        with(.a; .x | del(.)) -> {"a":{"y":2},"b":2,"s":[10,20],"t":"a b"}
        "#,
    )
}
